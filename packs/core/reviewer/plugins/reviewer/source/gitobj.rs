//! Read-only access to a repository's git objects in a bound folder: refs,
//! loose objects and pack files (with their deltas), commits and trees. It
//! never writes, never runs git, and reads only under `<root>/.git`.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;

const MAX_OBJECT: usize = 64 << 20;
const MAX_DELTA_DEPTH: usize = 64;
const MAX_WALK: usize = 200_000;

pub struct Repo {
    git: PathBuf,
    packs: Vec<(Vec<u8>, PathBuf)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    (text.len() == 40).then(|| (0..20).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()).collect::<Option<Vec<u8>>>()).flatten()
}

fn inflate(reader: impl Read, size: usize) -> Option<Vec<u8>> {
    if size > MAX_OBJECT {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    ZlibDecoder::new(reader).take(size as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() == size).then_some(out)
}

impl Repo {
    /// The repository whose `.git` folder sits in `root`. A linked worktree
    /// (`.git` as a file) points outside the folder and is refused.
    pub fn open(root: &str) -> Option<Repo> {
        let git = Path::new(root).join(".git");
        if !git.is_dir() {
            return None;
        }
        let mut packs = Vec::new();
        if let Ok(entries) = std::fs::read_dir(git.join("objects/pack")) {
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().is_some_and(|x| x == "idx") {
                    if let Ok(idx) = std::fs::read(&path) {
                        packs.push((idx, path.with_extension("pack")));
                    }
                }
            }
        }
        Some(Repo { git, packs })
    }

    fn line(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.git.join(rel)).ok().and_then(|t| t.lines().next().map(|l| l.trim().to_owned()))
    }

    /// The commit a ref names (`HEAD`, `refs/heads/x`, `refs/remotes/origin/x`).
    pub fn resolve(&self, name: &str) -> Option<String> {
        let mut name = name.to_owned();
        for _ in 0..5 {
            if crate::local::is_sha(&name) {
                return Some(name);
            }
            if name.contains("..") || name.starts_with('/') {
                return None;
            }
            match self.line(&name) {
                Some(l) if l.starts_with("ref: ") => name = l[5..].to_owned(),
                Some(l) if crate::local::is_sha(&l) => return Some(l),
                _ => {
                    let packed = std::fs::read_to_string(self.git.join("packed-refs")).ok()?;
                    return packed.lines().find_map(|l| {
                        let (sha, r) = l.split_once(' ')?;
                        (r.trim() == name && crate::local::is_sha(sha)).then(|| sha.to_owned())
                    });
                }
            }
        }
        None
    }

    pub fn branch(&self) -> String {
        self.line("HEAD").and_then(|h| h.strip_prefix("ref: refs/heads/").map(str::to_owned)).unwrap_or_default()
    }

    fn loose(&self, sha: &str) -> Option<(Kind, Vec<u8>)> {
        let file = File::open(self.git.join("objects").join(&sha[..2]).join(&sha[2..])).ok()?;
        let mut raw = Vec::new();
        ZlibDecoder::new(file).take(MAX_OBJECT as u64 + 64).read_to_end(&mut raw).ok()?;
        let nul = raw.iter().position(|b| *b == 0)?;
        let header = std::str::from_utf8(&raw[..nul]).ok()?;
        let kind = match header.split(' ').next()? {
            "commit" => Kind::Commit,
            "tree" => Kind::Tree,
            "blob" => Kind::Blob,
            "tag" => Kind::Tag,
            _ => return None,
        };
        Some((kind, raw[nul + 1..].to_vec()))
    }

    fn find_in_pack(idx: &[u8], sha: &[u8]) -> Option<u64> {
        if idx.len() < 8 + 1024 || idx[..4] != [0xff, b't', b'O', b'c'] {
            return None;
        }
        let fan = |i: usize| u32::from_be_bytes(idx[8 + 4 * i..12 + 4 * i].try_into().unwrap()) as usize;
        let total = fan(255);
        let (mut lo, mut hi) = (if sha[0] == 0 { 0 } else { fan(sha[0] as usize - 1) }, fan(sha[0] as usize));
        let names = 8 + 1024;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let at = &idx.get(names + 20 * mid..names + 20 * mid + 20)?;
            match at.cmp(&sha) {
                std::cmp::Ordering::Equal => {
                    let offsets = names + 20 * total + 4 * total;
                    let off = u32::from_be_bytes(idx.get(offsets + 4 * mid..offsets + 4 * mid + 4)?.try_into().ok()?);
                    if off & 0x8000_0000 == 0 {
                        return Some(off as u64);
                    }
                    let large = offsets + 4 * total + 8 * (off & 0x7fff_ffff) as usize;
                    return Some(u64::from_be_bytes(idx.get(large..large + 8)?.try_into().ok()?));
                }
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    fn packed(&self, pack: &Path, offset: u64, depth: usize) -> Option<(Kind, Vec<u8>)> {
        if depth > MAX_DELTA_DEPTH {
            return None;
        }
        let mut file = File::open(pack).ok()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut head = [0u8; 32];
        let n = file.read(&mut head).ok()?;
        let mut i = 0;
        let kind = (head[0] >> 4) & 7;
        let mut size = (head[0] & 15) as usize;
        let mut shift = 4;
        while head[i] & 0x80 != 0 {
            i += 1;
            if i >= n {
                return None;
            }
            size |= ((head[i] & 0x7f) as usize) << shift;
            shift += 7;
        }
        i += 1;
        let base = match kind {
            6 => {
                let mut b = head[i];
                let mut rel = (b & 0x7f) as u64;
                while b & 0x80 != 0 {
                    i += 1;
                    b = head[i];
                    rel = ((rel + 1) << 7) | (b & 0x7f) as u64;
                }
                i += 1;
                Some(self.packed(pack, offset.checked_sub(rel)?, depth + 1)?)
            }
            7 => {
                let sha = hex(head.get(i..i + 20)?);
                i += 20;
                Some(self.object_at(&sha, depth + 1)?)
            }
            _ => None,
        };
        file.seek(SeekFrom::Start(offset + i as u64)).ok()?;
        let data = inflate(std::io::BufReader::new(file), size)?;
        match (kind, base) {
            (1, _) => Some((Kind::Commit, data)),
            (2, _) => Some((Kind::Tree, data)),
            (3, _) => Some((Kind::Blob, data)),
            (4, _) => Some((Kind::Tag, data)),
            (6 | 7, Some((k, base))) => Some((k, apply_delta(&base, &data)?)),
            _ => None,
        }
    }

    fn object_at(&self, sha: &str, depth: usize) -> Option<(Kind, Vec<u8>)> {
        if let Some(found) = self.loose(sha) {
            return Some(found);
        }
        let raw = unhex(sha)?;
        self.packs.iter().find_map(|(idx, pack)| Self::find_in_pack(idx, &raw).and_then(|off| self.packed(pack, off, depth)))
    }

    pub fn object(&self, sha: &str) -> Option<(Kind, Vec<u8>)> {
        crate::local::is_sha(sha).then(|| self.object_at(sha, 0)).flatten()
    }

    fn commit(&self, sha: &str) -> Option<(String, Vec<String>)> {
        let (kind, data) = self.object(sha)?;
        if kind != Kind::Commit {
            return None;
        }
        let text = String::from_utf8_lossy(&data);
        let mut tree = String::new();
        let mut parents = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                break;
            }
            if let Some(t) = line.strip_prefix("tree ") {
                tree = t.to_owned();
            } else if let Some(p) = line.strip_prefix("parent ") {
                parents.push(p.to_owned());
            }
        }
        Some((tree, parents))
    }

    pub fn tree_of(&self, commit: &str) -> Option<String> {
        self.commit(commit).map(|c| c.0)
    }

    /// Every file of a tree: path to blob hash. Submodules and links are left out.
    pub fn files(&self, tree: &str) -> Option<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![(String::new(), tree.to_owned())];
        while let Some((prefix, sha)) = stack.pop() {
            let (kind, data) = self.object(&sha)?;
            if kind != Kind::Tree {
                return None;
            }
            let mut i = 0;
            while i < data.len() {
                let sp = i + data[i..].iter().position(|b| *b == b' ')?;
                let nul = sp + data[sp..].iter().position(|b| *b == 0)?;
                let mode = std::str::from_utf8(&data[i..sp]).ok()?;
                let name = String::from_utf8_lossy(&data[sp + 1..nul]).into_owned();
                let child = hex(data.get(nul + 1..nul + 21)?);
                i = nul + 21;
                let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                match mode {
                    "40000" => stack.push((path, child)),
                    "100644" | "100755" => {
                        out.insert(path, child);
                    }
                    _ => {}
                }
            }
        }
        Some(out)
    }

    /// The nearest common ancestor of two commits, or None past the walk limit.
    pub fn merge_base(&self, a: &str, b: &str) -> Option<String> {
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::from([b.to_owned()]);
        while let Some(c) = queue.pop_front() {
            if seen.len() > MAX_WALK || !seen.insert(c.clone()) {
                continue;
            }
            queue.extend(self.commit(&c)?.1);
        }
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::from([a.to_owned()]);
        while let Some(c) = queue.pop_front() {
            if seen.contains(&c) {
                return Some(c);
            }
            if visited.len() > MAX_WALK || !visited.insert(c.clone()) {
                continue;
            }
            queue.extend(self.commit(&c)?.1);
        }
        None
    }

    /// The text of a blob, when it is UTF-8 and not binary.
    pub fn text(&self, blob: &str) -> Option<String> {
        let (kind, data) = self.object(blob)?;
        (kind == Kind::Blob && !data.contains(&0)).then(|| String::from_utf8(data).ok()).flatten()
    }
}

fn varint(data: &[u8], i: &mut usize) -> Option<usize> {
    let (mut value, mut shift) = (0usize, 0);
    loop {
        let b = *data.get(*i)?;
        *i += 1;
        value |= ((b & 0x7f) as usize) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            return Some(value);
        }
    }
}

fn apply_delta(base: &[u8], delta: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0;
    let base_len = varint(delta, &mut i)?;
    let size = varint(delta, &mut i)?;
    if base_len != base.len() || size > MAX_OBJECT {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    while i < delta.len() {
        let op = delta[i];
        i += 1;
        if op & 0x80 != 0 {
            let (mut off, mut len) = (0usize, 0usize);
            for bit in 0..4 {
                if op & (1 << bit) != 0 {
                    off |= (*delta.get(i)? as usize) << (8 * bit);
                    i += 1;
                }
            }
            for bit in 0..3 {
                if op & (0x10 << bit) != 0 {
                    len |= (*delta.get(i)? as usize) << (8 * bit);
                    i += 1;
                }
            }
            if len == 0 {
                len = 0x10000;
            }
            out.extend_from_slice(base.get(off..off + len)?);
        } else if op != 0 {
            out.extend_from_slice(delta.get(i..i + op as usize)?);
            i += op as usize;
        } else {
            return None;
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deltas_copy_and_insert() {
        // base "hello world", result "hello there world"
        let base = b"hello world";
        let delta = [11, 17, 0x90, 6, 6, b't', b'h', b'e', b'r', b'e', b' ', 0x91, 6, 5];
        assert_eq!(apply_delta(base, &delta).unwrap(), b"hello there world");
        assert!(apply_delta(b"short", &delta).is_none());
    }
}
