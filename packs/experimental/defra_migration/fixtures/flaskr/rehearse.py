"""Exercise only the pinned tutorial's disposable SQLite fixture."""
from contextlib import closing
from hashlib import sha256
from pathlib import Path
import sqlite3
import tempfile
import time

from store import Store


class Interrupted(Exception):
    pass


def snapshot(db):
    users = db.execute("SELECT id,username,password FROM user ORDER BY id").fetchall()
    posts = db.execute("SELECT id,title,body,author_id,created FROM post ORDER BY id").fetchall()
    return users, posts, dict(db.execute("SELECT name,seq FROM sqlite_sequence"))


def target(db):
    users = [(u["id"], u["username"], u["password"]) for u in db.users()]
    posts = sorted((p["id"], p["title"], p["body"], p["author_id"], str(p["created"]))
                   for p in db.posts())
    return users, posts


def resume(db, source, interrupt=False):
    users, posts, high = source
    current_users, current_posts = target(db)
    if not set(current_users) <= set(users) or not set(current_posts) <= set(posts):
        raise ValueError("destination differs from fixture")
    for uid, name, password in users:
        if not db.user(uid=uid):
            db.register(name, password, uid)
            if interrupt:
                raise Interrupted
    for pid, title, body, author, created in posts:
        if not db.post(pid):
            db.create(title, body, author, pid, created)
    for kind, value in high.items():
        db.reserve(kind, value)
    if target(db) != (users, posts):
        raise ValueError("incomplete import")


def run(root):
    path = root / "fixture.sqlite"
    with closing(sqlite3.connect(path)) as db:
        db.executescript(Path("flaskr/schema.sql").read_text())
        db.executescript(Path("tests/data.sql").read_text())
        db.execute("INSERT INTO post(title,body,author_id) VALUES ('removed','',1)")
        db.execute("DELETE FROM post WHERE id=2")
        db.commit()
    before = sha256(path.read_bytes()).digest()
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        source = snapshot(db)
    dest = root / "staging"
    try:
        with closing(Store(dest)) as db:
            resume(db, source, interrupt=True)
    except Interrupted:
        pass
    else:
        raise RuntimeError("expected interruption")
    with closing(Store(dest)) as db:
        if target(db) != (source[0][:1], []):
            raise RuntimeError("unexpected restart point")
        resume(db, source)
    with closing(Store(dest)) as db:
        resume(db, source)
        db.create("new", "body", 1)
        if not db.post(3) or db.post(2):
            raise RuntimeError("reused deleted ID")
        try:
            resume(db, source)
        except ValueError as error:
            if str(error) != "destination differs from fixture":
                raise
        else:
            raise RuntimeError("accepted divergent target")
    if sha256(path.read_bytes()).digest() != before:
        raise RuntimeError("source modified")
    print("Restart, parity, retry, deleted ID, divergence and source digest passed")
    print("SQLite bytes", path.stat().st_size, "target file bytes after new post",
          sum(p.stat().st_size for p in dest.rglob("*") if p.is_file()))


if __name__ == "__main__":
    start = time.monotonic()
    with tempfile.TemporaryDirectory() as directory:
        run(Path(directory))
    print("Elapsed seconds", round(time.monotonic() - start, 3))
