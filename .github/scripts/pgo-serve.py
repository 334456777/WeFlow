"""`weflow serve` 的 PGO 训练（#500），由 pgo-build.sh 在它的合成账号上运行。

用法：pgo-serve.py <weflow> <群聊 ID> <私聊 ID>   （WEFLOW_HOME 指向账号的目录）

启动服务，用账号里的 ID 把命令 API 进程内读取（`/api/`，从 `/openapi.json` 取得）的每个 GET 路由各调用两次，
其中几个还带上其他选项（解析过的行、下一页、缩略图），然后像 Ctrl+C 那样停止服务，让它写出 profile：
被杀掉的进程不写 profile。要联网、要等待事件或要用到账号里没有的东西的路由不调用。调用失败时输出一条警告，
构建继续进行，只是少了它本来会记下的计数。没有调用的路由、每次都什么也没回答的路由
（读不到任何行的读取只运行很少的代码）同样输出警告：参数没有值，或者 ID 不在账号里，都会造成这种情况。
"""
import json
import os
import signal
import subprocess
import sys
import threading
import urllib.error
import urllib.parse
import urllib.request

TOKEN = "pgo-training"
SKIPPED = {
    "/api/push/messages",  # 不会结束的事件流
    "/api/sns/media",  # 从微信的服务器下载
    "/api/insight/get",  # 需要一条见解，账号里没有
    "/api/db/detect",  # 在本机上查找微信的文件夹
    "/api/db/wxid",
}
# 在合成账号上什么也不回答的路由：账号里没有它们要找的东西。
EMPTY_OK = {
    "/api/analytics/excluded",  # 没有人被排除在统计之外
}
# `chat counts` 和 `chat statuses` 一次问多少个会话，与会话列表的一页相同。
SESSIONS = 30
# 回答消息文件的路由，以及带这种文件的消息的类型。
MEDIA = {"/api/chat/image-data": 3, "/api/chat/image-info": 3, "/api/chat/voice-data": 34, "/api/chat/video-data": 43}
# 失败过的路由：`get` 已经报告过，不必再说它们什么也没回答。
FAILED = set()


def warn(message):
    print(f"::warning::PGO serve training: {message}", flush=True)


def nothing(answer):
    """回答里是否没有可读的内容：没有正文、`{}`、`[]`，或者是含有列表、而其中每个列表和对象都为空的对象
    （`{"messages": [], "hasMore": false}`）；数字、标志和文字不算内容。"""
    if isinstance(answer, dict):
        parts = [v for v in answer.values() if isinstance(v, (dict, list))]
        return not answer or (any(isinstance(v, list) for v in parts) and not any(parts))
    return answer is None or (isinstance(answer, (list, bytes, str)) and not answer)


def main():
    weflow, group, friend = sys.argv[1:4]
    weflow = os.path.abspath(weflow)  # Windows 上带 `/` 的相对路径在哪里都找不到
    windows = os.name == "nt"
    if windows:
        import ctypes

        # 是否忽略 Ctrl+C 会传给子进程：服务不能继承这个设置
        ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)
    server = subprocess.Popen(
        [weflow, "--json", "serve", "--port", "0", "--api-token", TOKEN, "--api-only"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        # 给服务单独一个控制台，`stop` 发出的 Ctrl+C 只到达它
        creationflags=subprocess.CREATE_NEW_CONSOLE if windows else 0,
    )
    try:
        base = None
        for line in server.stderr:
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if isinstance(event, dict) and event.get("type") == "server_started":
                base = event["url"].rstrip("/")
                break
        if base is None:
            warn("the server did not start")
            return
        threading.Thread(target=lambda: [None for _ in server.stderr], daemon=True).start()
        train(base, group, friend)
    finally:
        stop(server, windows)


def get(base, path, params=None, raw=False, quiet=False):
    # 列表的每一项写成一个参数
    url = base + path + ("?" + urllib.parse.urlencode(params, doseq=True) if params else "")
    request = urllib.request.Request(url, headers={"Authorization": f"Bearer {TOKEN}"})
    try:
        with urllib.request.urlopen(request, timeout=120) as reply:
            body = reply.read()
    except (urllib.error.URLError, TimeoutError) as err:
        # 404、500 等回答（HTTPError）带着打开的连接，不关闭时回收它要出 ResourceWarning
        if isinstance(err, urllib.error.HTTPError):
            err.close()
        if not quiet:
            FAILED.add(path)
            warn(f"{path}: {err}")
        return None
    if raw or reply.headers.get_content_type() != "application/json":
        return body
    return json.loads(body).get("data")


def train(base, group, friend):
    spec = json.loads(get(base, "/openapi.json", raw=True) or b"{}")
    messages = get(base, "/api/chat/messages", {"session-id": group, "limit": 3000, "parsed": "true"}) or []

    def media_call(path, kind):
        # 不是每条消息的文件都在磁盘上（十几个视频里大约有一个）：取第一条有回答的
        for m in [m for m in messages if m.get("localType") == kind][:200]:
            params = {"session-id": group, "local-id": m["localId"], "create-time": m["createTime"]}
            if get(base, path, params, quiet=True) is not None:
                return (path, params)
        return None

    # 回答是包着列表的对象：群成员、公众号
    members = (get(base, "/api/group/members", {"chatroom-id": group, "counts": "true"}) or {}).get("members") or []
    # 选一个发过消息的成员，读取成员消息的路由才有行可读
    member = max(members, key=lambda m: m.get("messageCount") or 0, default={}).get("username") or friend
    accounts = (get(base, "/api/biz/accounts") or {}).get("accounts") or []
    account = next((a["username"] for a in accounts if a.get("username")), None)
    # 会话列表的一页要问数量和状态的会话；传进来的两个会话排在最前
    listed = [s["username"] for s in get(base, "/api/chat/sessions") or [] if s.get("username")]
    sessions = [group, friend] + [s for s in listed if s not in (group, friend)]
    sessions = sessions[:SESSIONS]

    calls = []
    for path, methods in spec.get("paths", {}).items():
        if "get" not in methods or not path.startswith("/api/") or path in SKIPPED:
            continue
        params = {}
        for p in methods["get"].get("parameters", []):
            if "$ref" in p:
                p = spec["components"]["parameters"][p["$ref"].rsplit("/", 1)[-1]]
            name = p["name"]
            if name == "sessions":
                # 不是必需的参数，但不给会话时什么也不读
                params[name] = sessions
                continue
            if not p.get("required"):
                continue
            if name in ("session-id", "chatroom-id"):
                params[name] = group
            elif name == "keyword":
                params[name] = "好"
            elif name == "username":
                params[name] = account if path.startswith("/api/biz/") else member if path.startswith("/api/group/") else friend
            else:
                params = None
                break
        if path in MEDIA:
            call = media_call(path, MEDIA[path])
            if call:
                calls.append(call)
        elif params is not None and all(v is not None for v in params.values()):
            if path == "/api/chat/message" and messages:
                params.update({"local-id": messages[0]["localId"], "create-time": messages[0]["createTime"]})
            calls.append((path, params))
    for session in (group, friend):
        calls += [
            ("/api/chat/messages", {"session-id": session, "limit": 200}),
            ("/api/chat/messages", {"session-id": session, "limit": 200, "parsed": "true"}),
            ("/api/chat/messages", {"session-id": session, "limit": 200, "offset": 1000, "parsed": "true"}),
            ("/api/chat/search", {"keyword": "的", "session": session, "parsed": "true"}),
            ("/api/chat/detail", {"session-id": session, "extra": "true"}),
        ]
    if messages and messages[-1].get("_cursor"):
        calls.append(("/api/chat/messages", {"session-id": group, "limit": 200, "before": messages[-1]["_cursor"]}))
    image = next((params for path, params in calls if path == "/api/chat/image-data"), None)
    if image:
        calls.append(("/api/chat/image-data", {**image, "variant": "thumb"}))
    calls.append(("/api/chat/contacts", {"parsed": "true"}))
    calls.append(("/api/group/members", {"chatroom-id": group, "counts": "true"}))
    full = {}  # 路由是否回答过有内容的结果
    for _ in range(2):
        for path, params in calls:
            full[path] = not nothing(get(base, path, params)) or full.get(path, False)
    print(f"PGO serve training: {len(calls)} reads, twice", flush=True)
    for path, methods in spec.get("paths", {}).items():
        if "get" not in methods or not path.startswith("/api/") or path in SKIPPED:
            continue
        if path not in full:
            # 媒体路由要用带文件的消息调用：账号里可能没有这样的消息
            why = "no message of the account has its file" if path in MEDIA else "a parameter it needs has no value"
            warn(f"{path} was not called: {why}")
        elif not full[path] and path not in FAILED and path not in EMPTY_OK:
            warn(f"{path} answered nothing every time: what it does with rows is not trained")


def stop(server, windows):
    if server.poll() is not None:
        warn(f"the server exited early ({server.returncode})")
        return
    if windows:
        # Ctrl+C 只能发给控制台：由一个辅助进程附加到服务的控制台上再发送
        subprocess.run([sys.executable, __file__, "--ctrl-c", str(server.pid)], check=False)
    else:
        server.send_signal(signal.SIGINT)
    try:
        server.wait(timeout=60)
    except subprocess.TimeoutExpired:
        warn("the server did not stop: killed, its profile is lost")
        server.kill()
        server.wait()


def ctrl_c(pid):
    import ctypes

    kernel = ctypes.windll.kernel32
    kernel.FreeConsole()
    if not kernel.AttachConsole(pid):
        sys.exit(f"cannot attach to the console of {pid}")
    kernel.SetConsoleCtrlHandler(None, True)  # 这个辅助进程忽略自己发出的事件
    kernel.GenerateConsoleCtrlEvent(0, 0)  # 向控制台的所有进程发送 CTRL_C_EVENT


if __name__ == "__main__":
    if sys.argv[1:2] == ["--ctrl-c"]:
        ctrl_c(int(sys.argv[2]))
    else:
        main()
