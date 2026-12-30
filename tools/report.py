"""Export the measurements from compare.py without launching a terminal."""
import argparse
import csv
import json
from pathlib import Path
from statistics import median

TARGET = Path(__file__).resolve().parents[1] / "target"
NAMES = {"wry": "Wry", "cpu": "Native CPU", "gpu": "Native GPU"}


def summarize(trials):
    summary = {}
    for mode in NAMES:
        group = [t for t in trials if t["mode"] == mode]
        if not group:
            continue
        if len({(t["grid"], t["adapter"]) for t in group}) != 1:
            raise ValueError(f"Grid or adapter changed during {mode} runs")
        if len({t.get("han", False) for t in group}) != 1:
            raise ValueError("Cannot mix standard and Han replays")
        metrics = [t["metrics"] for t in group]
        summary[mode] = {k: median(m[k] for m in metrics) for k in metrics[0]}
        summary[mode]["adapter"] = group[0]["adapter"]
        summary[mode]["grid"] = group[0]["grid"]
        summary[mode]["runs"] = len(group)
        summary[mode]["han"] = group[0].get("han", False)
    return summary


def lifecycle(summary):
    yield "| 模式 | 轮数 | 可见 MiB | 最小化 MiB | 恢复后 MiB | 恢复至提交 ms |"
    yield "| --- | ---: | ---: | ---: | ---: | ---: |"
    for mode, m in summary.items():
        yield (f"| {NAMES[mode]} | {m['runs']} | {m['visible_mib']:.1f} | "
               f"{m['minimized_mib']:.1f} | {m['resumed_mib']:.1f} | {m['resume_ms']:.1f} |")


def markdown(summary):
    if "windows" in next(iter(summary.values())):
        yield "| 模式 | 窗口 | 设备 | 空闲私有 MiB | 空闲工作集 MiB |"
        yield "| --- | ---: | ---: | ---: | ---: |"
        for mode, m in summary.items():
            yield (f"| {NAMES[mode]} | {m['windows']} | {m['devices']} | "
                   f"{m['idle_mib']:.1f} | {m['idle_ws_mib']:.1f} |")
        return
    if "resume_ms" in next(iter(summary.values())):
        yield from lifecycle(summary)
        return
    yield "| 模式 | 轮数 | 字符网格 | 启动 ms | 空闲私有 MiB | 负载峰值 MiB | 空闲工作集 MiB | 含 Shell 空闲私有 MiB |"
    yield "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
    for mode, m in summary.items():
        yield (f"| {NAMES[mode]} | {m['runs']} | {m['grid']} | {m['startup_ms']:.0f} | "
               f"{m['idle_mib']:.1f} | {m['load_peak_mib']:.1f} | "
               f"{m['idle_ws_mib']:.1f} | {m['tree_idle_mib']:.1f} |")
    yield ""
    yield "| 目标写入频率 | 模式 | 批次 p50 ms | 批次 p95 ms | 写入至确认 p95 ms | 独立确认 / 240 | 合并数 |"
    yield "| --- | --- | ---: | ---: | ---: | ---: | ---: |"
    for rate in (60, 120, "local"):
        for mode, m in summary.items():
            if f"n{rate}" not in m:
                continue
            label = "120 Hz 原位改写" if rate == "local" else f"{rate} Hz 滚屏"
            count = m[f"n{rate}"]
            yield (f"| {label} | {NAMES[mode]} | {m[f'p50_{rate}']:.2f} | "
                   f"{m[f'p95_{rate}']:.2f} | {m[f'delay95_{rate}']:.2f} | "
                   f"{count:g} | {240-count:g} |")


def comparison(before, after, allow_api=False):
    yield "| 模式 | 指标 | 优化前 | 优化后 | 变化 |"
    yield "| --- | --- | ---: | ---: | ---: |"
    for mode, new in after.items():
        old = before[mode]
        def gpu_name(m):
            return m["adapter"].rsplit(" · ", 1)[0] if allow_api and mode == "gpu" else m["adapter"]
        if old["grid"] != new["grid"] or gpu_name(old) != gpu_name(new):
            raise ValueError(f"Grid or adapter mismatch for {mode}")
        if old.get("han", False) != new.get("han", False):
            raise ValueError("Compare matching text workloads")
        if old.get("windows") != new.get("windows"):
            raise ValueError("Compare the same number of visible windows")
        if ("resume_ms" in old) != ("resume_ms" in new):
            raise ValueError("Both inputs must use the same workload")
        measures = [
            ("idle_mib", "空闲私有内存 MiB", 1),
            ("idle_ws_mib", "空闲工作集 MiB", 1),
            ("load_peak_mib", "负载峰值 MiB", 1),
            ("startup_ms", "启动 ms", 0),
            ("p50_60", "60 Hz 滚屏 p50 ms", 2),
            ("p50_120", "120 Hz 滚屏 p50 ms", 2),
            ("p95_120", "120 Hz 滚屏 p95 ms", 2),
            ("p50_local", "120 Hz 原位改写 p50 ms", 2),
            ("p95_local", "120 Hz 原位改写 p95 ms", 2),
        ]
        if "windows" in new:
            measures = [
                ("devices", "设备数", 0),
                ("idle_mib", "空闲私有内存 MiB", 1),
                ("idle_ws_mib", "空闲工作集 MiB", 1),
            ]
        if "resume_ms" in new:
            measures = [
                ("visible_mib", "可见私有内存 MiB", 1),
                ("minimized_mib", "最小化私有内存 MiB", 1),
                ("resumed_mib", "恢复后私有内存 MiB", 1),
                ("resume_ms", "恢复至提交 ms", 1),
            ]
        for key, label, digits in measures:
            delta = new[key] / old[key] - 1
            yield (f"| {NAMES[mode]} | {label} | {old[key]:.{digits}f} | "
                   f"{new[key]:.{digits}f} | {delta:+.1%} |")


def measured(path):
    return [t for t in json.loads(path.read_text(encoding="utf-8")) if t["round"]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", nargs="?", type=Path, default=TARGET / "renderer-results.json")
    parser.add_argument("--csv", type=Path, default=TARGET / "renderer-trials.csv")
    parser.add_argument("--baseline", type=Path, help="Earlier compare.py JSON for the same workloads")
    parser.add_argument("--allow-api-change", action="store_true",
                        help="Compare different APIs on the same GPU model")
    args = parser.parse_args()
    trials = measured(args.input)
    if not trials:
        parser.error("No measured runs after warmup")
    summary = summarize(trials)
    fields = ["round", "mode", "grid", "adapter", "han"]
    with args.csv.open("w", encoding="utf-8-sig", newline="") as file:
        writer = csv.writer(file)
        columns = list(dict.fromkeys(k for t in trials for k in t["metrics"]))
        writer.writerow(fields + columns)
        for t in trials:
            writer.writerow([t.get(k, False) for k in fields] + [t["metrics"].get(k) for k in columns])
    if args.baseline:
        print("\n".join(comparison(summarize(measured(args.baseline)), summary, args.allow_api_change)))
        print()
    print("\n".join(markdown(summary)))


if __name__ == "__main__":
    main()
