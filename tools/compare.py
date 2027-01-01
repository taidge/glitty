"""Windows Release PTY replay. See docs/PERFORMANCE.md for metrics and limitations."""
import argparse
import json
import math
import os
import pathlib
import statistics
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"
sys.path.insert(0, str(TARGET / "bench-py"))
import psutil

MODES = ("wry", "cpu", "gpu")


def build():
    cmd = ["cargo", "test", "--locked", "--release", "-p", "glitty", "--bin", "glitty",
           "--no-run", "--message-format=json-render-diagnostics"]
    lines = subprocess.check_output(cmd, cwd=ROOT).splitlines()
    return next(obj["executable"] for obj in map(json.loads, lines)
                if obj.get("executable") and obj["target"]["name"] == "glitty")


def now():
    return time.time_ns() // 1000


def snapshot(root):
    children = root.children(recursive=True)
    with_web = []
    total = 0
    for child in [root, *children]:
        try:
            mem = child.memory_info()
            total += mem.private
            if child == root or child.name().lower() == "msedgewebview2.exe":
                with_web.append(mem)
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            # The host can exit between poll() and memory_info(). Dropping
            # this sample avoids recording a negative count of WebView children.
            if child == root:
                raise psutil.NoSuchProcess(root.pid)
    return [now(), len(with_web)-1, sum(m.private for m in with_web),
            sum(m.rss for m in with_web), total]


def run(path, mode, lifecycle=False, windows=1, isolate=False, han=False, hints=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("GLITTY_")}
    env.update(GLITTY_COMPARE=mode, GLITTY_BENCH_PROFILE=str(TARGET / "compare-profile"))
    if mode == "gpu" and os.getenv("GLITTY_CHECK_GPU_SCROLL"):
        env["GLITTY_CHECK_GPU_SCROLL"] = "1"
    if hints:
        env["GLITTY_HINTS"] = hints
    if han:
        env["GLITTY_HAN"] = "1"
    if windows > 1:
        env["GLITTY_MULTI"] = str(windows)
    if isolate:
        env["GLITTY_ISOLATE"] = "1"
    if lifecycle:
        env["GLITTY_LIFECYCLE"] = "1"
    samples = []
    # A file rather than a pipe avoids blocking the host on the JSON output.
    log = TARGET / ("compare-" + mode + ".log")
    with log.open("wb") as stream:
        start = now()
        proc = subprocess.Popen([path, "--exact", "desktop::compare_renderers", "--ignored",
                                 "--nocapture"], cwd=ROOT, env=env, stdout=stream,
                                stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW)
        root = psutil.Process(proc.pid)
        while proc.poll() is None:
            if now()-start > 45_000_000:
                proc.kill()
                proc.wait()
                raise TimeoutError(mode)
            try:
                samples.append(snapshot(root))
            except psutil.NoSuchProcess:
                break
            time.sleep(0.06)
        if proc.wait() != 0:
            raise RuntimeError(f"{mode} failed, see {log}")
    text = log.read_text(encoding="utf-8")
    data = json.loads(next(line.split("GLITTY_RESULT ", 1)[1] for line in text.splitlines()
                           if "GLITTY_RESULT " in line))
    if hints and bool(data["hint_frames"]) != (hints == "on"):
        raise RuntimeError("Unexpected suggestion visibility")
    if han and not data.get("han_seen"):
        raise RuntimeError("Missing Chinese PTY output")
    if lifecycle and "GLITTY_GPU_RELEASED" not in text:
        raise RuntimeError("GPU sleep deadline did not fire")
    if mode == "gpu" and (data["adapter"].startswith("CPU") or data["adapter"] == "Wry"):
        raise RuntimeError("GPU not available. Refusing to label CPU fallback as GPU.")
    if mode == "wry" and not any(item[1] >= 2 for item in samples):
        raise RuntimeError("WebView2 processes not captured")
    if mode != "wry" and any(item[1] > 0 for item in samples):
        raise RuntimeError("Unexpected WebView2 child during Native test")
    reuse = next((line.split() for line in text.splitlines() if line.startswith("GLITTY_REUSE ")), None)
    if reuse:
        data.update(partial=int(reuse[1]), scrolls=int(reuse[2]))
    grid = next((line.split() for line in text.splitlines() if line.startswith("GLITTY_GRID ")), None)
    if mode == "gpu" and (not grid or int(grid[1]) == 0):
        raise RuntimeError("The terminal GPU pipeline was not exercised")
    if env.get("GLITTY_CHECK_GPU_SCROLL") and not data.get("scrolls"):
        raise RuntimeError("No GPU scroll frames verified")
    if grid:
        data["grid_frames"] = int(grid[1])
    if mode == "gpu" and windows == 1:
        counts = next(line.split()[1:] for line in text.splitlines() if line.startswith("GLITTY_ATLAS "))
        data["atlas"] = dict(zip(("hits", "misses", "clears", "fallbacks", "evictions"), map(int, counts)))
        data["layouts"] = next(int(line.split()[1]) for line in text.splitlines() if line.startswith("GLITTY_LAYOUTS "))
        data["paints"] = next(int(line.split()[1]) for line in text.splitlines() if line.startswith("GLITTY_PAINTS "))
    data.update(hints=hints, han=han, mode=mode, start_us=start, samples=samples)
    return data


def percentile(seq, p):
    return sorted(seq)[math.ceil(p * len(seq))-1]


def metrics(data):
    ready = data["ready_us"]
    if "windows" in data:
        samples = [s for s in data["samples"] if ready+400000 < s[0] < data["end_us"]-100000]
        return dict(windows=data["windows"], devices=data["devices"],
                    idle_mib=round(statistics.median(s[2] for s in samples)/2**20, 3),
                    idle_ws_mib=round(statistics.median(s[3] for s in samples)/2**20, 3))
    if "restore" in data:
        def sample(start, end):
            return round(statistics.median(s[2] for s in data["samples"] if start < s[0] < end)/2**20, 3)
        return dict(visible_mib=sample(ready+400000,data["minimize"]-100000),
                    minimized_mib=sample(data["restore"]-900000,data["restore"]-100000),
                    resumed_mib=sample(data["resumed"]+250000,data["resumed"]+1100000),
                    resume_ms=(data["resumed"]-data["restore"])/1000)
    frames = data["frames"]
    if ready <= data["start_us"] or not frames:
        raise ValueError("Missing ready marker or PTY frames")
    idle = [s for s in data["samples"] if ready+400000 < s[0] < frames[0][2]-100000]
    if not idle or (data["mode"] == "wry" and min(s[1] for s in idle) < 2):
        raise ValueError("Incomplete idle or WebView2 sample")
    busy = [s for s in data["samples"] if frames[0][2] <= s[0] <= frames[-1][3]]
    out = {"startup_ms": (ready-data["start_us"])/1000,
           "idle_mib": statistics.median(s[2] for s in idle)/2**20,
           "idle_ws_mib": statistics.median(s[3] for s in idle)/2**20,
           "tree_idle_mib": statistics.median(s[4] for s in idle)/2**20,
           "load_peak_mib": max(s[2] for s in busy)/2**20,
           "web_children": max(s[1] for s in busy)}
    for rate in (60, 120, 121):
        rows = [f for f in frames if f[0] == rate]
        last = 59 if rate == 121 and data.get("hints") else 239
        if not rows or rows[-1][1] != last:
            raise ValueError(f"Missing last marker at {rate} Hz")
        cost = [f[4]/1000 for f in rows]
        delay = [(f[3]-f[2])/1000 for f in rows]
        out.update({f"n{rate}":len(rows), f"p50_{rate}":statistics.median(cost),
                    f"p95_{rate}":percentile(cost,0.95),
                    f"delay95_{rate}":percentile(delay,0.95),
                    f"span_ms_{rate}":(rows[-1][2]-rows[0][2])/1000})
    out.update(partial=data.get("partial", 0), scrolls=data.get("scrolls", 0))
    if "atlas" in data:
        out.update(data["atlas"], paints=data["paints"], layouts=data["layouts"], grid_frames=data["grid_frames"])
    # 121 labels the final phase (in-place updates or the 20 Hz prompt replay).
    return {k.replace("121", "local"): round(v, 3) for k, v in out.items()}


def main():
    if sys.platform != "win32":
        raise SystemExit("This PTY benchmark requires Windows and WebView2.")
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--modes", nargs="+", choices=MODES, default=list(MODES))
    ap.add_argument("--out",type=pathlib.Path,default=TARGET/"renderer-results.json")
    ap.add_argument("--lifecycle", action="store_true", help="Measure GPU minimize and restore")
    ap.add_argument("--windows", type=int, choices=range(1, 7), default=1)
    ap.add_argument("--isolate", action="store_true", help="Disable multi-window GPU sharing in this test")
    ap.add_argument("--han", action="store_true", help="Replay 32 Han characters per write")
    ap.add_argument("--hints", choices=["on", "off"], help="Replace local updates with a prompt replay")
    args = ap.parse_args()
    if args.hints:
        if args.windows != 1 or args.lifecycle or args.han:
            ap.error("--hints requires the single-window standard replay")
        if args.out == TARGET / "renderer-results.json":
            args.out = TARGET / f"hints-{args.hints}.json"
    if args.han:
        if args.windows != 1 or args.lifecycle:
            ap.error("--han requires the single-window throughput replay")
        if args.out == TARGET / "renderer-results.json":
            args.out = TARGET / "han.json"
    if args.isolate and args.windows == 1:
        ap.error("--isolate requires multiple windows")
    if args.windows > 1:
        if args.lifecycle:
            ap.error("Run lifecycle separately")
        args.modes = ["gpu"]
        if args.out == TARGET / "renderer-results.json":
            variant = "isolated" if args.isolate else "shared"
            args.out = TARGET / f"gpu-{args.windows}-{variant}.json"
    if args.lifecycle:
        args.modes = ["gpu"]
        if args.out == TARGET / "renderer-results.json":
            args.out = TARGET / "gpu-lifecycle.json"
    if args.rounds < 0:
        ap.error("--rounds must be nonnegative")
    exe = build()
    results = []
    for i in range(args.rounds+1):
        for mode in args.modes[i % len(args.modes):]+args.modes[:i % len(args.modes)]:
            trial = run(exe, mode, args.lifecycle, args.windows, args.isolate, args.han, args.hints)
            trial.update(round=i,metrics=metrics(trial))
            if args.hints:
                trial["metrics"]["hint_frames"] = trial["hint_frames"]
            results.append(trial)
            print(i,mode,trial["adapter"],trial["grid"],trial["metrics"],flush=True)
            args.out.write_text(json.dumps(results, ensure_ascii=False), encoding="utf-8")
            time.sleep(.4)
    for mode in args.modes:
        group = [t["metrics"] for t in results if t["mode"] == mode and t["round"] > 0]
        if group:
            print(mode,{k:statistics.median(m[k] for m in group) for k in group[0]})


if __name__ == "__main__":
    main()
