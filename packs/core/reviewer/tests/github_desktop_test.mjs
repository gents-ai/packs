import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import test from "node:test";
import { bridge, github, grants } from "../scripts/github-desktop.mjs";

const args = ["--account", "owner", "--read", "org/project"];
const head = "a".repeat(40);
const review = { event: "COMMENT", body: "Checked", comments: [], commit_id: head };
const path = "/repos/org/project/pulls/17/reviews";

async function fixture(t, extra = []) {
  const sent = [];
  const server = bridge(grants([...args, ...extra]), { read: "reader", main: "main" }, async (...call) => {
    sent.push(call);
    return Response.json({ login: "owner" });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => server.close());
  const request = async (url, body, key = "reader") => {
    const result = await fetch("http://127.0.0.1:" + server.address().port + url, {
      method: body ? "POST" : "GET", headers: { authorization: "Bearer " + key }, body: JSON.stringify(body),
    });
    return result;
  };
  const call = async (...args) => {
    const result = await request(...args);
    await result.text();
    return result.status;
  };
  return { call, request, sent };
}

test("posting needs both the main session and a matching grant", async t => {
  assert.throws(() => grants([...args, "--post", "elsewhere/repo"]));
  const reader = await fixture(t);
  assert.equal(await reader.call(path, review, "main"), 403);
  const { call, sent } = await fixture(t, ["--post", "org/project"]);
  assert.equal(await call(path, review), 403);
  assert.equal(await call(path, { ...review, event: "APPROVE" }, "main"), 403);
  assert.equal(await call(path, review, "main"), 200);
  assert.deepEqual(sent, [[path, "POST", review]]);
});

test("only approved reads and the exact discovery query reach GitHub", async t => {
  const { call, sent } = await fixture(t);
  const query = readFileSync(new URL("../plugins/reviewer/source/pulls.graphql", import.meta.url), "utf8").trim();
  const variables = { owner: "org", name: "project" };
  assert.equal(await call("/graphql", { query: "mutation { x }", variables }), 403);
  assert.equal(await call("/graphql", { query, variables: { ...variables, name: "private" } }), 403);
  assert.equal(await call("/user", undefined, "expired"), 403);
  for (const route of ["/repos/org/other/pulls/1", "/orgs/org/members/dev", "/repos/org/project/issues",
    "/repos/org/project/contents/%252e%252e/file?ref=" + head, "/search/code?per_page=30&q=x%20repo:org/other"]) {
    assert.equal(await call(route), 403);
  }
  assert.equal(sent.length, 0);
  assert.equal(await call("/graphql", { query, variables }), 200);
  for (const route of ["/repos/org/project/pulls/1", "/repos/org/project/contents/src/main.rs?ref=" + head,
    "/search/code?per_page=30&q=hello%20repo%3Aorg%2Fproject"]) assert.equal(await call(route), 200);
});

test("a removed or mismatched account cannot submit a review", async () => {
  let token = "stub";
  const send = github("owner", async () => token, async (url, options) => {
    assert.equal(url, "https://api.github.com/user");
    assert.equal(options.redirect, "error");
    return Response.json({ login: "other" });
  });
  await assert.rejects(send(path, "POST", review), /mismatch/);
  token = "";
  await assert.rejects(send(path, "POST", review), /Sign in/);
});

test("only the main session can check grants and it only verifies the login", async t => {
  const { call, request, sent } = await fixture(t);
  assert.equal(await call("/access"), 403);
  const result = await request("/access", undefined, "main");
  assert.deepEqual(await result.json(), { login: "owner", read: ["org/project"], post: [] });
  assert.deepEqual(sent, [["/user", "GET"]]);
});
