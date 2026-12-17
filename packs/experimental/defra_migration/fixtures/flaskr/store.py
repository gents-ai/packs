"""Single-process DefraDB adapter for the pinned Flaskr rehearsal."""
import ctypes as c
from datetime import datetime, timezone
import json
import os
from uuid import uuid4


class Result(c.Structure):
    _fields_ = [("status", c.c_int), ("error", c.c_void_p), ("value", c.c_void_p)]


class Opened(c.Structure):
    _fields_ = [("status", c.c_int), ("error", c.c_void_p), ("node", c.c_size_t)]


lib = c.CDLL(os.environ["FLASKR_DEFRA_LIBRARY"])


def bind(name, result, *args):
    fn = getattr(lib, name)
    fn.restype, fn.argtypes = result, args
    return fn


init = bind("defra_mobile_init", Result)
open_node = bind("defra_mobile_open_node", Opened, c.c_char_p)
close_node = bind("defra_mobile_close_node", Result, c.c_size_t)
schema = bind("defra_mobile_ensure_schema", Result, c.c_size_t, c.c_char_p)
execute = bind("defra_mobile_execute", Result, c.c_size_t, c.c_char_p)
free = bind("defra_free_string", None, c.c_void_p)


def check(result):
    try:
        if result.status:
            raise RuntimeError(c.string_at(result.error).decode() if result.error else "FFI error")
        if isinstance(result, Opened):
            if not result.node:
                raise RuntimeError("missing node")
            return result.node
        if result.value:
            return c.string_at(result.value)
    finally:
        if result.error:
            free(result.error)
        if isinstance(result, Result) and result.value:
            free(result.value)


check(init())
SCHEMA = b"""
type BlogUser {
  legacyId: Int! @index(unique: true)
  username: String! @index(unique: true)
  password: String!
}
type BlogPost {
  legacyId: Int! @index(unique: true)
  author: Int!
  created: String!
  title: String!
  body: String!
  nonce: String!
}
type BlogSequence {
  kind: String! @index(unique: true)
  high: Int!
}
"""


class DuplicateUsername(Exception):
    pass


class Store:
    def __init__(self, directory):
        directory.mkdir(parents=True, exist_ok=True)
        self.node = check(open_node(json.dumps({"dbPath": str(directory), "inMemory": False}).encode()))
        try:
            check(schema(self.node, SCHEMA))
        except Exception:
            self.close()
            raise

    def close(self):
        if self.node:
            node, self.node = self.node, None
            check(close_node(node))

    def query(self, query, **variables):
        if not self.node:
            raise RuntimeError("closed")
        payload = json.dumps({"query": query, "variables": variables}).encode()
        response = json.loads(check(execute(self.node, payload)))
        if response.get("errors"):
            raise RuntimeError(response["errors"])
        return response["data"]["rows"]

    def reserve(self, kind, value=None):
        rows = self.query("query($k:String!){rows:BlogSequence(filter:{kind:{_eq:$k}}){high}}", k=kind)
        high = rows[0]["high"] if rows else 0
        if value is None:
            value = high + 1
        if high < value:
            self.query("""mutation($k:String!,$n:Int!){
              rows:upsert_BlogSequence(filter:{kind:{_eq:$k}},
                add:{kind:$k,high:$n},update:{high:$n}){_docID}}""", k=kind, n=value)
        return value

    def users(self):
        return self.query("{rows:BlogUser(order:{legacyId:ASC}){id:legacyId username password}}")

    def user(self, *, username=None, uid=None):
        return next((u for u in self.users() if u["id"] == uid or u["username"] == username), None)

    def register(self, username, password, uid=None):
        if self.user(username=username):
            raise DuplicateUsername()
        self.query("""mutation($i:Int!,$u:String!,$p:String!){
          rows:create_BlogUser(input:{legacyId:$i,username:$u,password:$p}){_docID}}""",
                   i=self.reserve("user", uid), u=username, p=password)

    def posts(self):
        users = {u["id"]: u["username"] for u in self.users()}
        rows = self.query("""{rows:BlogPost(order:{created:DESC}){
          id:legacyId author_id:author created title body}}""")
        for row in rows:
            row["created"] = datetime.fromisoformat(row["created"])
            row["username"] = users[row["author_id"]]
        return rows

    def post(self, pid):
        return next((p for p in self.posts() if p["id"] == pid), None)

    def create(self, title, body, author, pid=None, created=None):
        if not self.user(uid=author):
            raise ValueError("missing author")
        created = created or datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M:%S")
        self.query("""mutation($i:Int!,$a:Int!,$t:String!,$b:String!,$c:String!,$n:String!){
          rows:create_BlogPost(input:{legacyId:$i,author:$a,title:$t,body:$b,created:$c,nonce:$n}){_docID}}""",
                   i=self.reserve("post", pid), a=author, t=title, b=body, c=created, n=str(uuid4()))

    def update(self, pid, title, body):
        self.query("""mutation($i:Int!,$t:String!,$b:String!){
          rows:update_BlogPost(filter:{legacyId:{_eq:$i}},input:{title:$t,body:$b}){_docID}}""",
                   i=pid, t=title, b=body)

    def delete(self, pid):
        self.query("mutation($i:Int!){rows:delete_BlogPost(filter:{legacyId:{_eq:$i}}){_docID}}", i=pid)
