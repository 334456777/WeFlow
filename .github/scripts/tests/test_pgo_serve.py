"""pgo-serve.py 的测试：什么样的回答算「什么也没回答」（`nothing`），以及 `train` 对一个假的 `weflow serve`
调用了哪些路由、带什么参数，又对哪些路由给出警告。

假的服务在本机的随机端口上监听，按测试的 `/openapi.json` 和数据回答，记下每个请求。"""
import contextlib
import gc
import io
import json
import threading
import unittest
import urllib.parse
import warnings
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from common import load

pgo_serve = load("pgo-serve.py")
GROUP, FRIEND = "group@chatroom", "wxid_friend"


class Nothing(unittest.TestCase):
    def test_answers_without_content(self):
        for answer in (None, b"", "", [], {}, {"messages": [], "hasMore": False},
                       {"items": [], "meta": {}, "total": 0, "next": None}):
            self.assertTrue(pgo_serve.nothing(answer), answer)

    def test_answers_with_content(self):
        for answer in (b"\xff\xd8", "text", [0], [{}], {"messages": [{"localId": 1}], "hasMore": True},
                       {"items": [], "meta": {"total": 3}}, {"items": [[]]},
                       # 不含列表的对象是一份读到的结果（统计、详情），不论其中的值是什么
                       {"count": 0}, {"enabled": False}, {"meta": {}},
                       0, 0.0, False, True):
            self.assertFalse(pgo_serve.nothing(answer), answer)


def param(name, required=False):
    return {"name": name, "in": "query", "required": required, "schema": {"type": "string"}}


# 与 `weflow serve` 的 `/openapi.json` 同样形状的一小份：参数可以直接写，也可以引用 components
SPEC = {
    "openapi": "3.1.0",
    "components": {"parameters": {"SessionId": param("session-id", True)}},
    "paths": {
        "/health": {"get": {"parameters": []}},
        "/api/chat/sessions": {"get": {"parameters": [param("limit")]}},
        "/api/chat/messages": {"get": {"parameters": [{"$ref": "#/components/parameters/SessionId"}, param("limit"),
                                                      param("offset"), param("before"), param("parsed")]}},
        "/api/chat/message": {"get": {"parameters": [{"$ref": "#/components/parameters/SessionId"},
                                                     param("local-id"), param("create-time")]}},
        "/api/chat/search": {"get": {"parameters": [param("keyword", True), param("session")]}},
        "/api/chat/statuses": {"get": {"parameters": [param("sessions")]}},
        "/api/chat/contact": {"get": {"parameters": [param("username", True)]}},
        "/api/chat/image-data": {"get": {"parameters": [{"$ref": "#/components/parameters/SessionId"},
                                                        param("local-id", True), param("create-time", True)]}},
        "/api/chat/video-data": {"get": {"parameters": [{"$ref": "#/components/parameters/SessionId"},
                                                        param("local-id", True), param("create-time", True)]}},
        "/api/chat/export": {"post": {"parameters": []}},
        "/api/group/members": {"get": {"parameters": [param("chatroom-id", True), param("counts")]}},
        "/api/group/member-messages": {"get": {"parameters": [param("chatroom-id", True), param("username", True)]}},
        "/api/biz/accounts": {"get": {"parameters": []}},
        "/api/biz/messages": {"get": {"parameters": [param("username", True)]}},
        "/api/push/messages": {"get": {"parameters": []}},
        "/api/sns/media": {"get": {"parameters": [param("url", True)]}},
        "/api/analytics/excluded": {"get": {"parameters": []}},
        "/api/analytics/quiet": {"get": {"parameters": []}},
        "/api/report/thing": {"get": {"parameters": [param("thing-id", True)]}},
        "/api/broken": {"get": {"parameters": []}},
    },
}
MESSAGES = [
    {"localId": 1, "createTime": 100, "localType": 1},
    {"localId": 2, "createTime": 101, "localType": 3},
    {"localId": 3, "createTime": 102, "localType": 3},
    {"localId": 4, "createTime": 103, "localType": 43},
    {"localId": 5, "createTime": 104, "localType": 1, "_cursor": "c-5"},
]
DATA = {
    "/api/chat/messages": MESSAGES,
    "/api/chat/sessions": [{"username": GROUP}, {"username": "s1"}, {"username": FRIEND}, {"username": ""},
                           *({"username": f"s{i}"} for i in range(2, 40))],
    "/api/group/members": {"members": [{"username": "m1", "messageCount": 5}, {"username": "m2", "messageCount": 9},
                                       {"username": "m3"}]},
    "/api/biz/accounts": {"accounts": [{"username": ""}, {"username": "gh_biz"}]},
    "/api/analytics/excluded": [],
    "/api/analytics/quiet": {"rows": [], "hasMore": False},
}


class FakeServe(ThreadingHTTPServer):
    """按 SPEC 和 DATA 回答的 `weflow serve`：图片只有第 3 条消息的文件在磁盘上，视频一个也没有。"""

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.asked = []
        self.lock = threading.Lock()

    @property
    def base(self):
        return f"http://127.0.0.1:{self.server_address[1]}"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, status, body, kind="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        url = urllib.parse.urlsplit(self.path)
        query = urllib.parse.parse_qs(url.query)
        if self.headers.get("Authorization") != f"Bearer {pgo_serve.TOKEN}":
            return self.send(401, b'{"success":false}')
        with self.server.lock:
            self.server.asked.append((url.path, query))
        if url.path == "/openapi.json":
            return self.send(200, json.dumps(SPEC).encode())
        if url.path == "/api/broken":
            return self.send(500, b'{"success":false}')
        if url.path in ("/api/chat/image-data", "/api/chat/video-data"):
            if url.path.endswith("image-data") and query.get("local-id") == ["3"]:
                return self.send(200, b"\xff\xd8\xff", "image/jpeg")
            return self.send(404, b'{"success":false}')
        data = DATA.get(url.path, {"rows": [{"n": 1}]})
        return self.send(200, json.dumps({"success": True, "data": data}).encode())


class Training(unittest.TestCase):
    def setUp(self):
        self.server = FakeServe()
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        pgo_serve.FAILED.clear()
        printed = io.StringIO()
        # `get` 关闭 404、500 的回答（HTTPError）：回收时没有 ResourceWarning（#1449）
        with contextlib.redirect_stdout(printed), warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always", ResourceWarning)
            pgo_serve.train(self.server.base, GROUP, FRIEND)
            gc.collect()
        self.lines = printed.getvalue().splitlines()
        leaked = [str(w.message) for w in caught if issubclass(w.category, ResourceWarning)]
        self.assertEqual(leaked, [])

    def calls(self, path):
        return [query for asked, query in self.server.asked if asked == path]

    def test_each_read_is_called_twice_with_values_from_the_account(self):
        self.assertEqual(self.calls("/api/chat/contact"), [{"username": [FRIEND]}] * 2)
        self.assertEqual(self.calls("/api/chat/search").count({"keyword": ["好"]}), 2)
        # 群成员的消息用发过最多消息的成员，公众号用第一个有名字的
        self.assertEqual(self.calls("/api/group/member-messages"), [{"chatroom-id": [GROUP], "username": ["m2"]}] * 2)
        self.assertEqual(self.calls("/api/biz/messages"), [{"username": ["gh_biz"]}] * 2)
        # 单条消息用读到的第一条
        self.assertEqual(self.calls("/api/chat/message"),
                         [{"session-id": [GROUP], "local-id": ["1"], "create-time": ["100"]}] * 2)

    def test_the_sessions_of_one_page_are_asked_with_the_two_given_first(self):
        (first, second) = self.calls("/api/chat/statuses")
        self.assertEqual(first, second)
        self.assertEqual(len(first["sessions"]), pgo_serve.SESSIONS)
        self.assertEqual(first["sessions"][:4], [GROUP, FRIEND, "s1", "s2"])

    def test_media_is_read_through_the_first_message_whose_file_is_there(self):
        image = {"session-id": [GROUP], "local-id": ["3"], "create-time": ["102"]}
        missing, found, *trained = self.calls("/api/chat/image-data")
        # 第 2 条消息的图片不在磁盘上，换下一条
        self.assertEqual((missing["local-id"], found), (["2"], image))
        # 训练时每一遍各读一次原图和缩略图
        self.assertEqual(trained, [image, {**image, "variant": ["thumb"]}] * 2)

    def test_extra_reads_with_other_options(self):
        pages = self.calls("/api/chat/messages")
        # 第一次读是为了取得消息，之后每个会话三种读法、各两次，最后一页以游标接着读
        self.assertEqual(pages[0], {"session-id": [GROUP], "limit": ["3000"], "parsed": ["true"]})
        for session in (GROUP, FRIEND):
            for extra in ({}, {"parsed": ["true"]}, {"offset": ["1000"], "parsed": ["true"]}):
                self.assertEqual(pages.count({"session-id": [session], "limit": ["200"], **extra}), 2)
        self.assertEqual(pages.count({"session-id": [GROUP], "limit": ["200"], "before": ["c-5"]}), 2)

    def test_routes_that_must_not_be_called_are_not(self):
        asked = {path for path, _ in self.server.asked}
        for path in ("/api/push/messages", "/api/sns/media", "/health", "/api/chat/export", "/api/report/thing"):
            self.assertNotIn(path, asked)

    def test_warnings_name_what_the_training_missed(self):
        warning = "::warning::PGO serve training: "
        self.assertEqual([line for line in self.lines if line.startswith(warning)], [
            # 两遍训练各报告一次失败
            f"{warning}/api/broken: HTTP Error 500: Internal Server Error",
            f"{warning}/api/broken: HTTP Error 500: Internal Server Error",
            f"{warning}/api/chat/video-data was not called: no message of the account has its file",
            # 什么也没回答、又不在 EMPTY_OK 里的路由；已经报告过失败的 /api/broken 不另说
            f"{warning}/api/analytics/quiet answered nothing every time: what it does with rows is not trained",
            f"{warning}/api/report/thing was not called: a parameter it needs has no value",
        ])
        reads = [line for line in self.lines if not line.startswith(warning)]
        self.assertEqual(len(reads), 1)
        self.assertRegex(reads[0], r"^PGO serve training: \d+ reads, twice$")


if __name__ == "__main__":
    unittest.main()
