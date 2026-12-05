"""在 #488 的基准账号上测量一个 weflow 二进制，得出一个提交的结果（#601、#602）。

用法：
  python bench.py measure --exe EXE --commit SHA --account DIR --out DIR
      [--ref NAME] [--alloc EXE] [--anchor EXE --anchor-commit SHA [--anchor-alloc EXE]]
      [--runs N] [--load-seconds S] [--serve-bench EXE] [--only NAME[,NAME...]]
  python bench.py env --account DIR [--load-seconds S]

每个提交单独测量，保存它的 `result.json`；同一环境的任意两份结果之后由 `.github/bench/compare.mjs` 比较。
环境（`env`，由 `env` 模式打印）是两份结果要能比较必须保持相同的东西，而且只包括这些，长期的历史因此留在同一个环境里：
机器（CPU、逻辑 CPU 数、内存）、[`METHOD`]（这个脚本的测法）、账号（`manifest.json` 的哈希，其中写明了 profile；
以及 `spec.json` 里生成器的布局）和持续负载的时长；`key` 是环境的名称。每份结果都记下 Windows 的版本号，
但它不进环境键：系统更新带来的变化反映在锚点上。

在不同时间测量的两个提交，得不到交替测量带来的好处：两次测量之间机器会漂移（更新、温度、其他工作）。
因此 `--anchor` 二进制（同一环境的每份结果都用同一个提交）与目标交替测量，用同样的命令、负载和 `serve_bench`，
它的数字与目标的数字保存在一起：两份结果的锚点相差多少，机器就漂移了多少。目标就是锚点本身时，
它自己的数字就是锚点的数字。测量期间机器上其他进程占用的 CPU 也会采样（`quiet`）。

`--account` 是 `bench_account` 的工作目录（其中有 `home` 和 `manifest.json`）。每个二进制有自己的 home，
是那份配置的副本；每次运行前删除它的缓存，让每次运行都从同样的状态开始（账号的文件留在系统的文件缓存里：
每条命令先不计时地运行一次，把缓存填满）。

对最重的几条命令，目标和锚点交替，各测 `--runs` 次：
  - 墙钟时间，到第一个进度事件和到第一批工作完成的时间（`--progress`）
  - 用户态和内核态 CPU 时间、读写的逻辑字节数、页错误：来自 job object，包括进程及其子进程；
    Windows 不按进程统计系统文件缓存之外的磁盘读写
  - 进程的峰值工作集和 job 的峰值提交内存；每 20 ms 采样一次的内存和线程数曲线（保留耗时居中的那次运行的曲线），
    以及峰值线程数
  - 命令写出的内容和留下的缓存的大小
  - 带 `--alloc` / `--anchor-alloc`（带 `alloc-stats` feature 的构建，#513）时，再不计时地运行一次，
    统计分配次数、分配的字节数和存活堆的峰值

然后对每个二进制：`weflow serve` 上的持续负载（`--load-seconds`，默认 90），记下服务的延迟、吞吐量和内存曲线，
按时间分成四段取中位数，看内存是否稳定；以及 `serve_bench`（给出时），记下每个路由的延迟。最后是二进制的大小。

写出 `result.json`（字段名用英文，供 compare.mjs 和脚本读取），每条命令的输出放在 `logs/` 下。
这里不做判断：提交变慢不会让任何东西失败。
"""

import argparse
import ctypes
import ctypes.wintypes as wt
import datetime
import hashlib
import json
import math
import os
import platform
import random
import shutil
import statistics
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

import psutil

# 测量提交的方法的版本：测量的内容变了（命令和选项、负载、serve_bench 的运行方式或计时的内容、保存的数字）
# 就加一，用不同方法测得的结果因此不会互相比较。测得的东西不变的改动（注释、报告里的名称）不加，历史也就接得上。
#   1  第一个版本（#611）
#   2  serve_bench 以 --api-only 启动 serve，计时期间服务不下载网页（#948）
METHOD = 2
# 被测的提交，以及同一环境的每份结果都与之一起测量的提交
ROLES = ("target", "anchor")
TOKEN = "bench"
SAMPLE_SECONDS = 0.02
MIB = 1024 * 1024

# ---- Windows 的 job object：进程及其子进程的 CPU、读写和峰值内存 ----

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll")


class IoCounters(ctypes.Structure):
    _fields_ = [(n, ctypes.c_ulonglong) for n in (
        "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
        "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]


class BasicAccounting(ctypes.Structure):
    _fields_ = [
        ("TotalUserTime", ctypes.c_longlong),
        ("TotalKernelTime", ctypes.c_longlong),
        ("ThisPeriodTotalUserTime", ctypes.c_longlong),
        ("ThisPeriodTotalKernelTime", ctypes.c_longlong),
        ("TotalPageFaultCount", wt.DWORD),
        ("TotalProcesses", wt.DWORD),
        ("ActiveProcesses", wt.DWORD),
        ("TotalTerminatedProcesses", wt.DWORD),
    ]


class BasicAndIoAccounting(ctypes.Structure):
    _fields_ = [("Basic", BasicAccounting), ("Io", IoCounters)]


class BasicLimit(ctypes.Structure):
    _fields_ = [
        ("PerProcessUserTimeLimit", ctypes.c_longlong),
        ("PerJobUserTimeLimit", ctypes.c_longlong),
        ("LimitFlags", wt.DWORD),
        ("MinimumWorkingSetSize", ctypes.c_size_t),
        ("MaximumWorkingSetSize", ctypes.c_size_t),
        ("ActiveProcessLimit", wt.DWORD),
        ("Affinity", ctypes.c_size_t),
        ("PriorityClass", wt.DWORD),
        ("SchedulingClass", wt.DWORD),
    ]


class ExtendedLimit(ctypes.Structure):
    _fields_ = [
        ("BasicLimitInformation", BasicLimit),
        ("IoInfo", IoCounters),
        ("ProcessMemoryLimit", ctypes.c_size_t),
        ("JobMemoryLimit", ctypes.c_size_t),
        ("PeakProcessMemoryUsed", ctypes.c_size_t),
        ("PeakJobMemoryUsed", ctypes.c_size_t),
    ]


class ProcessMemoryCounters(ctypes.Structure):
    _fields_ = [("cb", wt.DWORD), ("PageFaultCount", wt.DWORD)] + [(n, ctypes.c_size_t) for n in (
        "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
        "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage")]


kernel32.CreateJobObjectW.restype = wt.HANDLE
kernel32.CreateJobObjectW.argtypes = (ctypes.c_void_p, wt.LPCWSTR)
kernel32.SetInformationJobObject.argtypes = (wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD)
kernel32.QueryInformationJobObject.argtypes = (wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p)
kernel32.AssignProcessToJobObject.argtypes = (wt.HANDLE, wt.HANDLE)
kernel32.CloseHandle.argtypes = (wt.HANDLE,)
kernel32.K32GetProcessMemoryInfo.argtypes = (wt.HANDLE, ctypes.c_void_p, wt.DWORD)
ntdll.NtResumeProcess.argtypes = (wt.HANDLE,)

CREATE_SUSPENDED = 0x4
JOB_BASIC_AND_IO_ACCOUNTING = 8
JOB_EXTENDED_LIMIT = 9
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000


def check(ok, what):
    if not ok:
        raise OSError(ctypes.get_last_error(), what)


class Job:
    """装着一个进程的 job object（进程以挂起状态启动，它的子进程从一开始就在 job 里）。"""

    def __init__(self):
        self.handle = kernel32.CreateJobObjectW(None, None)
        check(self.handle, "CreateJobObject")
        limit = ExtendedLimit()
        limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        check(kernel32.SetInformationJobObject(self.handle, JOB_EXTENDED_LIMIT, ctypes.byref(limit),
                                               ctypes.sizeof(limit)), "SetInformationJobObject")

    def start(self, args, **kw):
        proc = subprocess.Popen(args, creationflags=CREATE_SUSPENDED, **kw)
        check(kernel32.AssignProcessToJobObject(self.handle, int(proc._handle)), "AssignProcessToJobObject")
        ntdll.NtResumeProcess(int(proc._handle))
        return proc

    def accounting(self, proc):
        acc, ext = BasicAndIoAccounting(), ExtendedLimit()
        check(kernel32.QueryInformationJobObject(self.handle, JOB_BASIC_AND_IO_ACCOUNTING, ctypes.byref(acc),
                                                 ctypes.sizeof(acc), None), "QueryInformationJobObject")
        check(kernel32.QueryInformationJobObject(self.handle, JOB_EXTENDED_LIMIT, ctypes.byref(ext),
                                                 ctypes.sizeof(ext), None), "QueryInformationJobObject")
        mem = ProcessMemoryCounters()
        mem.cb = ctypes.sizeof(mem)
        # 进程退出后句柄仍然打开，这些计数也就还在
        check(kernel32.K32GetProcessMemoryInfo(int(proc._handle), ctypes.byref(mem), mem.cb), "GetProcessMemoryInfo")
        return {
            "user_ms": acc.Basic.TotalUserTime / 1e4,
            "kernel_ms": acc.Basic.TotalKernelTime / 1e4,
            "page_faults": acc.Basic.TotalPageFaultCount,
            "processes": acc.Basic.TotalProcesses,
            "read_bytes": acc.Io.ReadTransferCount,
            "write_bytes": acc.Io.WriteTransferCount,
            "other_io_bytes": acc.Io.OtherTransferCount,
            "read_ops": acc.Io.ReadOperationCount,
            "write_ops": acc.Io.WriteOperationCount,
            "peak_working_set": mem.PeakWorkingSetSize,
            "peak_job_commit": ext.PeakJobMemoryUsed,
        }

    def close(self):
        kernel32.CloseHandle(self.handle)


class Sampler(threading.Thread):
    """每隔 `interval` 秒采样一个进程的工作集和线程数，直到进程退出或调用 `stop`。"""

    def __init__(self, pid, start, interval=SAMPLE_SECONDS):
        super().__init__(daemon=True)
        self.proc, self.start_time, self.interval = psutil.Process(pid), start, interval
        self.samples, self.done = [], threading.Event()

    def run(self):
        while not self.done.is_set():
            try:
                with self.proc.oneshot():
                    rss, threads = self.proc.memory_info().rss, self.proc.num_threads()
            except psutil.Error:
                return
            self.samples.append((round(time.perf_counter() - self.start_time, 3), rss, threads))
            self.done.wait(self.interval)

    def stop(self):
        self.done.set()
        self.join()


# ---- 辅助函数 ----

def dir_bytes(path):
    total = 0
    for base, _, names in os.walk(path):
        for name in names:
            try:
                total += os.path.getsize(os.path.join(base, name))
            except OSError:
                pass
    return total


def median(values):
    values = [v for v in values if v is not None]
    return statistics.median(values) if values else None


def fresh_home(template, home):
    """只含 `template` 的配置的 home：没有缓存，也没有保存的状态。"""
    shutil.rmtree(home, ignore_errors=True)
    os.makedirs(home)
    shutil.copy2(os.path.join(template, "config.json"), home)


def clear_caches(home):
    shutil.rmtree(os.path.join(home, "cache"), ignore_errors=True)


def environment(home):
    return dict(os.environ, WEFLOW_HOME=home, WEFLOW_LANG="en", NO_COLOR="1")


# ---- 命令 ----

def commands(manifest, out, cursor):
    """基准账号上 CLI 最重的几条命令，最重的在前，然后是 #489 的消息读取：`(名称, argv, 条数, 输出)`。
    `cursor` 是最大的群中间一条消息的 `_cursor`。"""
    convs = manifest["conversations"]
    group = convs[0]
    private = max((c for c in convs if c["kind"] == "private"), key=lambda c: c["messages"])
    big, n = group["username"], group["messages"]
    o = lambda name: os.path.join(out, name)
    pages = [
        ("chat messages first page", ["chat", "messages", big, "--limit", "50"], 50, None),
        ("chat messages offset", ["chat", "messages", big, "--limit", "50", "--offset", str(n // 2)], 50, None),
    ]
    if cursor:
        pages.append(("chat messages cursor", ["chat", "messages", big, "--limit", "50", "--before", cursor], 50, None))
    return [
        ("export media images", ["export", "media", "--type", "image", "--session", big, "--out", o("media")],
         None, o("media")),
        ("export messages json with images",
         ["export", "messages", big, "--format", "json", "--media", "image", "--out", o("mi.json")], n, o("mi.json")),
        ("export messages json", ["export", "messages", big, "--format", "json", "--out", o("m.json")], n,
         o("m.json")),
        ("export messages chatlab", ["export", "messages", big, "--format", "chatlab", "--out", o("m.chatlab.json")],
         n, o("m.chatlab.json")),
        ("export messages excel", ["export", "messages", big, "--format", "excel", "--out", o("m.xlsx")], n,
         o("m.xlsx")),
        ("export messages html", ["export", "messages", big, "--format", "html", "--out", o("m.html")], n,
         o("m.html")),
        ("export messages txt", ["export", "messages", big, "--out", o("m.txt")], n, o("m.txt")),
        ("report annual", ["report", "annual", "generate"], manifest["messages"], None),
        # 每次运行都从没有缓存文件夹开始（clear_caches），会缓存汇总计数的版本也一样
        ("analytics overall", ["analytics", "overall"], None, None),
        ("group members", ["group", "members", big, "--counts"], n, None),
        ("group ranking", ["group", "ranking", big], n, None),
        ("chat export-stats", ["chat", "export-stats", big], n, None),
        ("chat date-counts", ["chat", "date-counts", big], n, None),
        ("chat search", ["chat", "search", "the", "--limit", "200"], None, None),
        ("report dual", ["report", "dual", "generate", "--friend", private["username"]], private["messages"], None),
        *pages,
    ]


def middle_cursor(exe, home, manifest):
    """`exe` 给出的最大的群中间那条消息的 `_cursor`；它不给时为 None。"""
    big = manifest["conversations"][0]
    proc = subprocess.run([exe, "chat", "messages", big["username"], "--limit", "1",
                           "--offset", str(big["messages"] // 2), "--json"],
                          env=environment(home), capture_output=True, stdin=subprocess.DEVNULL)
    try:
        return json.loads(proc.stdout)["data"][0]["_cursor"]
    except (ValueError, LookupError, TypeError):
        return None


def count_allocations(exe, home, argv, out_dir, log):
    """用带 `alloc-stats` feature（#513）的二进制再运行一次命令，不计时：返回它分配了多少；
    失败或没写出计数时为 None。"""
    clear_caches(home)
    shutil.rmtree(out_dir, ignore_errors=True)
    os.makedirs(out_dir)
    report = log + ".alloc.json"
    proc = subprocess.run([exe, *argv, "--json"], env=dict(environment(home), WEFLOW_ALLOC_STATS=report),
                          capture_output=True, stdin=subprocess.DEVNULL)
    with open(log, "wb") as f:
        f.write(proc.stdout + b"\n--- stderr ---\n" + proc.stderr)
    if proc.returncode != 0 or not os.path.exists(report):
        return None
    with open(report, encoding="utf-8") as f:
        counts = json.load(f)
    return {"allocations": counts["allocations"] + counts["reallocations"],
            "allocated_bytes": counts["allocatedBytes"], "peak_live_bytes": counts["peakLiveBytes"]}


def run_command(exe, home, args, out_dir, log):
    clear_caches(home)
    shutil.rmtree(out_dir, ignore_errors=True)
    os.makedirs(out_dir)
    job = Job()
    begin = time.perf_counter()
    # 选项放在命令后面，这是每个版本都接受的位置（v4.0.0 不接受放在命令前面）
    proc = job.start([exe, *args, "--json", "--progress"], env=environment(home), stdin=subprocess.DEVNULL,
                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    sampler = Sampler(proc.pid, begin)
    sampler.start()
    first = {"event": None, "batch": None}
    err_lines = []

    def read_err():
        for raw in proc.stderr:
            now = time.perf_counter() - begin
            line = raw.decode("utf-8", "replace").rstrip()
            err_lines.append(line)
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if event.get("type") != "progress":
                continue
            first["event"] = first["event"] or now
            if (event.get("total") or 0) > 1 and (event.get("current") or 0) > 0:
                first["batch"] = first["batch"] or now

    reader = threading.Thread(target=read_err, daemon=True)
    reader.start()
    stdout = proc.stdout.read()
    proc.wait()
    wall = time.perf_counter() - begin
    reader.join()
    sampler.stop()
    acc = job.accounting(proc)
    job.close()
    with open(log, "wb") as f:
        f.write(stdout + b"\n--- stderr ---\n" + "\n".join(err_lines).encode())
    samples = sampler.samples
    said = (stdout.decode("utf-8", "replace") + "\n".join(err_lines)).lower()
    return {
        "exit_code": proc.returncode,
        # 命令行拒绝了：这个版本还没有的命令、选项或取值
        "unsupported": proc.returncode != 0 and any(s in said for s in UNSUPPORTED),
        "wall_ms": wall * 1000,
        "first_event_ms": first["event"] and first["event"] * 1000,
        "first_batch_ms": first["batch"] and first["batch"] * 1000,
        **acc,
        "cpu_ms": acc["user_ms"] + acc["kernel_ms"],
        "peak_threads": max((s[2] for s in samples), default=None),
        "stdout_bytes": len(stdout),
        "output_bytes": dir_bytes(out_dir),
        "cache_bytes": dir_bytes(os.path.join(home, "cache")),
        "samples": samples,
    }


# 每条命令保存的中位数
METRICS = ("wall_ms", "first_batch_ms", "user_ms", "kernel_ms", "cpu_ms", "peak_working_set", "peak_job_commit",
           "peak_threads", "read_bytes", "write_bytes", "page_faults", "output_bytes", "cache_bytes")
# 内存曲线最多保留的点数
CURVE_POINTS = 300
# weflow 的命令行（clap）拒绝不认识的内容时说的话
UNSUPPORTED = ("unrecognized subcommand", "unexpected argument", "invalid value", "unrecognized option")


def curve(samples):
    """内存曲线，写成 `[[秒, MiB]]`；每段只保留峰值，精简到 CURVE_POINTS 个点。"""
    if not samples:
        return []
    step = max(1, math.ceil(len(samples) / CURVE_POINTS))
    out = []
    for i in range(0, len(samples), step):
        part = samples[i:i + step]
        top = max(part, key=lambda s: s[1])
        out.append([round(part[0][0], 3), round(top[1] / MIB, 1)])
    return out


def summarize(runs, items):
    """一个二进制运行一条命令的汇总：成功的几次运行的中位数、去掉采样的每次运行，以及耗时居中的那次运行的内存曲线；
    每次运行都被命令行拒绝（这个版本还没有这条命令）时为 `unsupported`，不算失败。"""
    ok = sorted((r for r in runs if r["exit_code"] == 0), key=lambda r: r["wall_ms"])
    unsupported = bool(runs) and all(r.get("unsupported") for r in runs)
    med = {k: median([r[k] for r in ok]) for k in METRICS}
    if items and med["wall_ms"]:
        med["items_per_s"] = items / (med["wall_ms"] / 1000)
    return {
        "median": med,
        "failed_runs": 0 if unsupported else len(runs) - len(ok),
        "unsupported": unsupported,
        "runs": [{k: v for k, v in r.items() if k != "samples"} for r in runs],
        "curve": curve(ok[len(ok) // 2]["samples"]) if ok else [],
    }


def bench_commands(args, exes, alloc_exes, homes, manifest, out):
    """`exes` 中各角色的 `{角色: {命令: 汇总}}`，各角色逐次交替运行。"""
    work = os.path.join(out, "work", "output")
    roles = [r for r in ROLES if r in exes]
    results = {r: {} for r in roles}
    cursor = middle_cursor(exes["target"], homes["target"], manifest)
    # 消息不带 `_cursor` 的版本还不支持按游标翻页：与它不认识的命令一样记为还没有
    if not cursor and (not args.only or "chat messages cursor" in args.only):
        results["target"]["chat messages cursor"] = {"argv": None, "items": 50, **summarize([], 50),
                                                     "unsupported": True}
    for name, argv, items, _ in commands(manifest, work, cursor):
        if args.only and name not in args.only:
            continue
        print(f"== {name}", flush=True)
        runs = {r: [] for r in roles}
        slug = name.replace(" ", "-")
        for r in roles:  # 不计时：把账号读进系统的文件缓存
            run_command(exes[r], homes[r], argv, work, os.path.join(out, "logs", f"{slug}-{r}-warmup.txt"))
        for i in range(args.runs):
            for r in (roles if i % 2 == 0 else roles[::-1]):
                run = run_command(exes[r], homes[r], argv, work, os.path.join(out, "logs", f"{slug}-{r}-{i}.txt"))
                runs[r].append(run)
                print(f"   {r} run {i}: {run['wall_ms']:.0f} ms, exit {run['exit_code']}", flush=True)
        for r in roles:
            entry = {"argv": argv, "items": items, **summarize(runs[r], items)}
            # 统计分配的构建与计时的运行分开运行，它每次调用多出的几个原子操作因此不影响计时
            if alloc_exes.get(r):
                counts = count_allocations(alloc_exes[r], homes[r], argv, work,
                                           os.path.join(out, "logs", f"{slug}-{r}-alloc.txt"))
                entry["median"].update(counts or {})
            results[r][name] = entry
    shutil.rmtree(work, ignore_errors=True)
    return results


# ---- `weflow serve` 上的持续负载 ----

def start_server(job, exe, home, log):
    # 参数被拒绝时，回答写在标准输出上：保留下来，用于下面的报错
    stdout = open(log + ".stdout", "w+b")
    proc = job.start([exe, "serve", "--port", "0", "--api-token", TOKEN, "--api-only", "--json"],
                     env=environment(home), stdin=subprocess.DEVNULL, stdout=stdout, stderr=subprocess.PIPE)
    begin = time.perf_counter()
    lines = []
    url = None
    for raw in proc.stderr:
        line = raw.decode("utf-8", "replace").rstrip()
        lines.append(line)
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "server_started":
            url = event["url"].rstrip("/")
            break
    if url is None:
        proc.wait()
        stdout.seek(0)
        said = stdout.read().decode("utf-8", "replace").strip()
        stdout.close()
        raise RuntimeError(f"weflow serve exited ({proc.returncode}) before it listened: "
                           + "\n".join(filter(None, [said, *lines])))
    stdout.close()
    started_ms = (time.perf_counter() - begin) * 1000

    def drain():
        with open(log, "w", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")
            for raw in proc.stderr:
                f.write(raw.decode("utf-8", "replace"))

    threading.Thread(target=drain, daemon=True).start()
    return proc, url, started_ms


def get(url, path):
    req = urllib.request.Request(url + path, headers={"Authorization": f"Bearer {TOKEN}"})
    begin = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            body = resp.read()
            status = resp.status
    except urllib.error.HTTPError as e:
        body, status = e.read(), e.code
    return status, len(body), (time.perf_counter() - begin) * 1000


def load_routes(manifest):
    convs = manifest["conversations"]
    big = convs[0]
    others = [c for c in convs[1:] if c["messages"] > 0][:50]
    q = urllib.parse.quote

    def route(rng):
        pick = rng.random()
        if pick < 0.35:
            offset = rng.randrange(max(1, big["messages"] - 50))
            return "messages-any-page", f"/api/chat/messages?session-id={q(big['username'])}&limit=50&offset={offset}"
        if pick < 0.55:
            c = rng.choice(others)
            return "messages-first-page", f"/api/chat/messages?session-id={q(c['username'])}&limit=50"
        if pick < 0.70:
            return "sessions", "/api/chat/sessions?limit=60"
        if pick < 0.80:
            word = rng.choice(["the", "ok", "好", "明天", "哈哈", "test"])
            return "search", f"/api/chat/search?keyword={q(word)}&limit=50"
        if pick < 0.90:
            c = rng.choice(others)
            return "date-counts", f"/api/chat/date-counts?session-id={q(c['username'])}"
        return "contacts", "/api/chat/contacts"

    return route


def sustained_load(exe, template, manifest, seconds, workers, out, role):
    home = os.path.join(out, "work", f"serve-home-{role}")
    fresh_home(template, home)
    job = Job()
    proc, url, started_ms = start_server(job, exe, home, os.path.join(out, "logs", f"serve-load-{role}.txt"))
    begin = time.perf_counter()
    sampler = Sampler(proc.pid, begin, interval=0.5)
    sampler.start()
    route = load_routes(manifest)
    replies, lock = [], threading.Lock()
    deadline = begin + seconds

    def worker(seed):
        rng = random.Random(seed)
        while time.perf_counter() < deadline:
            kind, path = route(rng)
            status, size, ms = get(url, path)
            with lock:
                replies.append((round(time.perf_counter() - begin, 3), kind, status, size, ms))

    threads = [threading.Thread(target=worker, args=(i,), daemon=True) for i in range(workers)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    elapsed = time.perf_counter() - begin
    sampler.stop()
    proc.terminate()
    proc.wait()
    acc = job.accounting(proc)
    job.close()

    samples = sampler.samples
    # 工作集在相邻的请求之间会波动几十 MiB（搜索要分配内存，分配器又把页还回去），因此按时间分成四段，
    # 看各段的中位数来判断趋势：泄漏会让每一段都升高
    quarters = [median([s[1] for s in samples if q * seconds / 4 <= s[0] < (q + 1) * seconds / 4]) for q in range(4)]
    quarters = [q / MIB if q is not None else None for q in quarters]
    by_kind = {}
    for _, kind, status, _, ms in replies:
        k = by_kind.setdefault(kind, {"ms": [], "errors": 0})
        k["ms"].append(ms)
        k["errors"] += status != 200
    lat = sorted(r[4] for r in replies)
    pct = lambda xs, p: xs[min(len(xs) - 1, int(p * len(xs)))] if xs else None
    return {
        "seconds": seconds,
        "workers": workers,
        "started_ms": started_ms,
        "requests": len(replies),
        "errors": sum(r[2] != 200 for r in replies),
        "requests_per_s": len(replies) / elapsed,
        "latency_ms": {"p50": pct(lat, 0.5), "p95": pct(lat, 0.95), "p99": pct(lat, 0.99), "max": lat[-1] if lat else None},
        "by_route": {k: {"n": len(v["ms"]), "errors": v["errors"], "p50": pct(sorted(v["ms"]), 0.5),
                         "p95": pct(sorted(v["ms"]), 0.95)} for k, v in sorted(by_kind.items())},
        "working_set_mib": {
            "quarter_medians": quarters,
            "peak": max(s[1] for s in samples) / MIB if samples else None,
            # 从第 2 段（缓存已经预热）到最后一段
            "growth": quarters[3] - quarters[1] if None not in (quarters[1], quarters[3]) else None,
        },
        "peak_threads": max((s[2] for s in samples), default=None),
        **{k: acc[k] for k in ("user_ms", "kernel_ms", "read_bytes", "write_bytes", "peak_job_commit")},
        "curve": curve(samples),
    }


def run_serve_bench(tool, exe, home, runs, out, role):
    save = os.path.join(out, "work", f"serve-bench-{role}.json")
    work = os.path.join(out, "work", "serve-bench")
    args = [os.path.abspath(tool), work, "--home", home, "--weflow", exe, "--runs", str(runs), "--save", save]
    with open(os.path.join(out, "logs", f"serve-bench-{role}.txt"), "wb") as log:
        code = subprocess.run(args, stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
                              env=dict(os.environ, WEFLOW_LANG="en")).returncode
    doc = None
    if os.path.exists(save):
        with open(save, encoding="utf-8") as f:
            doc = json.load(f)
    # 在它自己的合成账号上检查失败时，计时数据仍然保留；写一条 Actions 的警告，否则失败只留在日志里，没有人看到
    # （#1579）。较旧的二进制没有 serve_bench 用到的路由或参数时，那几项记为不支持，不算失败
    if code:
        print(f"::warning::serve_bench 在 {role} 自己的合成账号上检查未通过（退出码 {code}），计时照常保留，"
              f"见 serve-bench-{role}.txt", flush=True)
    return {"exit_code": code, "results": doc}


# ---- 测量期间的机器 ----

class OtherLoad(threading.Thread):
    """每隔 `interval` 秒采样机器上其他进程占用的 CPU，按占全部 CPU 的比例计：不算这个脚本和它启动的所有进程，
    比例高说明测量期间有别的东西在运行。"""

    def __init__(self, interval=2.0):
        super().__init__(daemon=True)
        self.interval, self.shares, self.done = interval, [], threading.Event()
        self.seen = {}  # `pid -> (创建时间, CPU 秒数)`；pid 被新进程重用时重新计算

    def _cpu(self):
        mine = {os.getpid()} | {c.pid for c in psutil.Process().children(recursive=True)}
        total, now = 0.0, {}
        for proc in psutil.process_iter(["pid", "create_time", "cpu_times"]):
            info = proc.info
            # pid 0 是 System Idle Process，它的 CPU 时间就是空闲时间
            if info["pid"] in mine or info["pid"] == 0 or not info["cpu_times"]:
                continue
            spent = info["cpu_times"].user + info["cpu_times"].system
            now[info["pid"]] = (info["create_time"], spent)
            before = self.seen.get(info["pid"])
            if before and before[0] == info["create_time"]:
                total += max(0.0, spent - before[1])
        self.seen = now
        return total

    def run(self):
        self._cpu()
        last = time.perf_counter()
        while not self.done.wait(self.interval):
            spent, now = self._cpu(), time.perf_counter()
            self.shares.append(spent / ((now - last) * os.cpu_count()) * 100)
            last = now

    def stop(self):
        self.done.set()
        self.join()
        s = sorted(self.shares)
        if not s:
            return {"samples": 0}
        pick = lambda q: round(s[min(len(s) - 1, int(q * len(s)))], 1)
        return {"samples": len(s), "p50_pct": pick(0.5), "p95_pct": pick(0.95), "max_pct": round(s[-1], 1),
                "busy_share": round(sum(x > 10 for x in s) / len(s), 3)}


def cpu_name():
    try:
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as k:
            return winreg.QueryValueEx(k, "ProcessorNameString")[0].strip()
    except OSError:
        return platform.processor()


def environment_of(account, load_seconds, load_workers):
    """两份结果要能比较必须相同的东西，以及表示它的键。"""
    with open(os.path.join(account, "manifest.json"), "rb") as f:
        manifest_bytes = f.read()
    manifest = json.loads(manifest_bytes)
    with open(os.path.join(account, "spec.json"), encoding="utf-8") as f:
        layout = json.load(f)["layout"]
    env = {
        "machine": {"cpu": cpu_name(), "cpus": os.cpu_count(),
                    "memory_gib": round(psutil.virtual_memory().total / 1024 ** 3)},
        "method": METHOD,
        # 账号里有什么由 manifest 决定，因此只保存它的哈希、大小和 profile 的名称
        "account": {"manifest": hashlib.sha256(manifest_bytes).hexdigest()[:16], "layout": layout,
                    "seed": manifest["seed"], "messages": manifest["messages"],
                    "conversations": len(manifest["conversations"]), "profile": manifest.get("profile")},
        "load": {"seconds": load_seconds, "workers": load_workers},
    }
    canonical = json.dumps(env, sort_keys=True, separators=(",", ":")).encode()
    return {"key": hashlib.sha256(canonical).hexdigest()[:12], **env}


def binary_info(exe):
    out = subprocess.run([exe, "--version"], capture_output=True, text=True).stdout.strip()
    return {"version": out, "bytes": os.path.getsize(exe)}


def measure(args):
    out = os.path.abspath(args.out)
    shutil.rmtree(os.path.join(out, "logs"), ignore_errors=True)
    os.makedirs(os.path.join(out, "logs"))
    template = os.path.join(args.account, "home")
    with open(os.path.join(args.account, "manifest.json"), encoding="utf-8") as f:
        manifest = json.load(f)
    # 只有锚点是另一个提交时才单独测量它
    own_anchor = not args.anchor or args.anchor_commit == args.commit
    exes = {"target": os.path.abspath(args.exe)}
    alloc_exes = {"target": args.alloc}
    if not own_anchor:
        exes["anchor"] = os.path.abspath(args.anchor)
        alloc_exes["anchor"] = args.anchor_alloc
    alloc_exes = {r: os.path.abspath(x) for r, x in alloc_exes.items() if x}
    homes = {r: os.path.join(out, "work", f"home-{r}") for r in exes}
    for r in exes:
        fresh_home(template, homes[r])

    quiet = OtherLoad()
    quiet.start()
    wanted = lambda part: not args.only or part in args.only
    parts = {r: {} for r in exes}
    for r, cmds in bench_commands(args, exes, alloc_exes, homes, manifest, out).items():
        parts[r]["commands"] = cmds
    if wanted("load") and args.load_seconds > 0:
        print("== sustained load", flush=True)
        for r in exes:
            # 服务起不来的提交不能丢掉此前已经测得的数字
            try:
                parts[r]["load"] = sustained_load(exes[r], template, manifest, args.load_seconds, args.load_workers,
                                                  out, r)
            except Exception as e:  # noqa: BLE001
                parts[r]["load_failed"] = str(e)
    if args.serve_bench and wanted("serve_bench"):
        print("== serve_bench", flush=True)
        for r in exes:
            parts[r]["serve_bench"] = run_serve_bench(args.serve_bench, exes[r], homes[r], args.runs, out, r)
    shutil.rmtree(os.path.join(out, "work"), ignore_errors=True)

    target = binary_info(exes["target"])
    doc = {
        "format": 1,
        "commit": args.commit,
        "ref": args.ref or None,
        "version": target["version"],
        "binary_bytes": target["bytes"],
        "measured_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "runs": args.runs,
        "only": args.only or None,
        "env": environment_of(args.account, args.load_seconds, args.load_workers),
        "os": f"{platform.system()} {platform.version()}",
        "quiet": quiet.stop(),
        **parts["target"],
    }
    if own_anchor:
        anchor = {"commit": args.commit, "version": target["version"], "binary_bytes": target["bytes"],
                  **json.loads(json.dumps(parts["target"]))}
    else:
        info = binary_info(exes["anchor"])
        anchor = {"commit": args.anchor_commit, "version": info["version"], "binary_bytes": info["bytes"],
                  **parts["anchor"]}
    # 漂移从中位数和墙钟时间读出：各次运行和曲线只随目标保存
    for e in (anchor.get("commands") or {}).values():
        e["walls"] = [r["wall_ms"] for r in e["runs"] if r["exit_code"] == 0]
        for k in ("runs", "curve", "argv"):
            e.pop(k, None)
    if anchor.get("load"):
        anchor["load"].pop("curve", None)
    doc["anchor"] = anchor
    with open(os.path.join(out, "result.json"), "w", encoding="utf-8") as f:
        json.dump(doc, f, ensure_ascii=False, indent=1)
    print(f"result: {os.path.join(out, 'result.json')}; other processes used {doc['quiet'].get('p50_pct')} % of "
          f"the CPU (p95 {doc['quiet'].get('p95_pct')} %)")


def main():
    # runner 的控制台可能是 cp1252
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    modes = p.add_subparsers(dest="mode", required=True)
    m = modes.add_parser("measure", help="measure one commit")
    m.add_argument("--exe", required=True)
    m.add_argument("--commit", required=True)
    m.add_argument("--ref", default="", help="the name given for the commit (a tag, a branch)")
    m.add_argument("--alloc", help="the commit built with the alloc-stats feature (#513): allocation counts")
    m.add_argument("--anchor", help="the anchor of the environment, measured in turns with --exe")
    m.add_argument("--anchor-commit", default="")
    m.add_argument("--anchor-alloc")
    m.add_argument("--runs", type=int, default=5)
    m.add_argument("--serve-bench")
    m.add_argument("--only", type=lambda s: [x.strip() for x in s.split(",") if x.strip()],
                   help="comma separated: command names, plus `load` and `serve_bench`")
    m.add_argument("--out", required=True)
    e = modes.add_parser("env", help="print the environment and its key as JSON")
    for sub in (m, e):
        sub.add_argument("--account", required=True)
        sub.add_argument("--load-seconds", type=int, default=90)
        sub.add_argument("--load-workers", type=int, default=4)
    args = p.parse_args()
    if args.mode == "env":
        print(json.dumps(environment_of(args.account, args.load_seconds, args.load_workers),
                         ensure_ascii=False))
        return
    if args.anchor and not args.anchor_commit:
        p.error("--anchor needs --anchor-commit")
    measure(args)


if __name__ == "__main__":
    main()
