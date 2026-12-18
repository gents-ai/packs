// Run from a trusted packs checkout. The runtime inherits only session grants.
import { execFile, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { parseArgs, promisify } from "node:util";
import { pathToFileURL } from "node:url";

const pulls = readFileSync(new URL("../plugins/reviewer/source/pulls.graphql", import.meta.url), "utf8").trim();
const repoName = /^[a-z0-9][a-z0-9-]*\/(?!\.{1,2}$)[a-z0-9_.-]+$/i;
const account = /^[a-z0-9][a-z0-9-]*$/i;
const origin = "https://api.github.com";

export function grants(args) {
  const list = { type: "string", multiple: true, default: [] };
  const { values } = parseArgs({ args, options: {
    account: { type: "string" }, read: list, post: list, members: list,
  } });
  const read = new Set(values.read.map(x => x.toLowerCase()));
  const post = new Set(values.post.map(x => x.toLowerCase()));
  const members = new Set(values.members.map(x => x.toLowerCase()));
  if (!account.test(values.account ?? "") || !read.size ||
      [...read].some(repo => !repoName.test(repo)) ||
      [...post].some(repo => !read.has(repo)) ||
      [...members].some(org => !account.test(org) || ![...read].some(repo => repo.startsWith(org + "/")))) {
    throw new Error("Use --account LOGIN --read OWNER/REPO [--post OWNER/REPO] [--members OWNER]");
  }
  return { read, post, members, login: values.account };
}

function allowed(scope, writer, method, path, body) {
  if (method === "POST" && path === "/graphql") {
    const { query, variables } = body;
    return query === pulls && Object.keys(body).length === 2 &&
      typeof variables?.owner === "string" && typeof variables.name === "string" &&
      Object.keys(variables).length === 2 && !variables.owner.includes("/") &&
      scope.read.has((variables.owner + "/" + variables.name).toLowerCase());
  }
  if (method === "GET" && path === "/user") return true;
  if (method === "GET" && path.startsWith("/search/code?per_page=30&q=")) {
    const query = decodeURIComponent(path.slice("/search/code?per_page=30&q=".length));
    const search = /^[\p{L}\p{N}_]+ repo:([\w-]+\/[\w.-]+)$/u.exec(query);
    return search && scope.read.has(search[1].toLowerCase());
  }
  const member = /^\/orgs\/([\w-]+)\/(?:members|teams\/[\w-]+\/memberships)\/[\w-]+$/.exec(path);
  if (member) return method === "GET" && scope.members.has(member[1].toLowerCase());
  const match = /^\/repos\/([\w-]+\/[\w.-]+)\/(.+)$/.exec(path);
  if (!match) return false;
  const repo = match[1].toLowerCase();
  const route = match[2];
  if (!scope.read.has(repo)) return false;
  if (method === "POST") {
    return writer && scope.post.has(repo) && /^pulls\/[1-9]\d*\/reviews$/.test(route) &&
      ["COMMENT", "REQUEST_CHANGES"].includes(body.event) &&
      typeof body.commit_id === "string" && /^[a-f0-9]{40}$/.test(body.commit_id) &&
      typeof body.body === "string" && Array.isArray(body.comments) &&
      Object.keys(body).length === 4;
  }
  if (method !== "GET") return false;
  if (/^pulls\/[1-9]\d*(?:\/files\?per_page=100&page=[1-9]\d*)?$/.test(route) ||
      /^git\/trees\/[a-f0-9]{40}\?recursive=1$/.test(route) ||
      /^compare\/[a-f0-9]{40}\.\.\.[a-f0-9]{40}(?:\?per_page=1)?$/.test(route)) return true;
  const file = /^contents\/([\w.%~/-]+)\?ref=[a-f0-9]{40}$/.exec(route);
  return file && file[1].split("/").every(part => {
    const name = decodeURIComponent(part);
    return name && name !== "." && name !== ".." && !/[/\\%\x00-\x1f]/.test(name);
  });
}

export function bridge(scope, keys, send) {
  return createServer({ requestTimeout: 15000 }, async (req, res) => {
    const deny = status => { res.writeHead(status); res.end(); };
    const auth = req.headers.authorization;
    const writer = auth === "Bearer " + keys.main;
    if (req.headers.origin || (!writer && auth !== "Bearer " + keys.read)) return deny(403);
    try {
      const chunks = [];
      let size = 0;
      for await (const chunk of req) {
        size += chunk.length;
        if (size > 1024 * 1024) return deny(413);
        chunks.push(chunk);
      }
      const body = size ? JSON.parse(Buffer.concat(chunks).toString()) : undefined;
      if (req.url === "/access" && req.method === "GET" && writer) {
        const user = await send("/user", "GET");
        if (!user.ok) return deny(401);
        const { login } = await user.json();
        res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
        return res.end(JSON.stringify({ login, read: [...scope.read], post: [...scope.post] }));
      }
      if (!allowed(scope, writer, req.method, req.url, body)) return deny(403);
      const response = await send(req.url, req.method, body);
      for (const name of ["x-ratelimit-remaining", "x-ratelimit-reset", "retry-after"]) {
        if (response.headers.has(name)) res.setHeader(name, response.headers.get(name));
      }
      res.writeHead(response.status);
      if (!response.body) return res.end();
      await pipeline(Readable.fromWeb(response.body), res);
    } catch {
      if (res.headersSent) res.destroy();
      else deny(502);
    }
  });
}

export function github(login, credential, request = fetch) {
  return async (path, method, body) => {
    const token = await credential(login);
    if (!token) throw new Error("Sign in with gh first");
    const headers = {
      authorization: "Bearer " + token, "user-agent": "gents-reviewer",
      accept: "application/vnd.github+json", "x-github-api-version": "2022-11-28",
    };
    const options = { headers, redirect: "error", signal: AbortSignal.timeout(25000) };
    const user = await request(origin + "/user", options);
    if (!user.ok || (await user.json()).login.toLowerCase() !== login.toLowerCase()) {
      throw new Error("GitHub account mismatch");
    }
    if (path === "/user") return Response.json({ login });
    if (path.includes("/contents/")) headers.accept = "application/vnd.github.raw+json";
    if (body) headers["content-type"] = "application/json";
    return request(origin + path, { ...options, method, body: JSON.stringify(body) });
  };
}

async function start() {
  const scope = grants(process.argv.slice(2));
  const env = { ...process.env };
  for (const key of ["GH_TOKEN", "GITHUB_TOKEN", "GH_DEBUG", "GH_HOST", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]) delete env[key];
  const send = github(scope.login, async login => {
    const { stdout } = await promisify(execFile)("gh", ["auth", "token", "--hostname", "github.com", "--user", login],
      { env, timeout: 5000 });
    return stdout.trim();
  });
  await send("/user", "GET");
  const keys = { read: randomBytes(32).toString("hex"), main: randomBytes(32).toString("hex") };
  const server = bridge(scope, keys, send);
  server.listen(18768, "127.0.0.1", () => {
    const runtime = spawn("gents", ["runtime", "server"], {
      stdio: "inherit", env: { ...env, REVIEWER_READ: keys.read, REVIEWER_MAIN: keys.main },
    });
    for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => runtime.kill(signal));
    runtime.on("error", () => console.error("Could not start Gents"));
    runtime.once("close", code => {
      process.exitCode = code ?? 1;
      server.close();
      server.closeAllConnections();
    });
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  start().catch(() => {
    console.error("Check gh login and grants. Use --account LOGIN --read OWNER/REPO [--post OWNER/REPO] [--members OWNER]");
    process.exitCode = 1;
  });
}
