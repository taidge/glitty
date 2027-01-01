# Glitty 渲染性能

## Native GPU 字体、布局与中文输出

在 Windows 11 Pro 26200、Core Ultra 9 285H、Intel Arc 140T 上，使用 D3D11、1060 × 680 可见窗口和 110 × 26 字符网格。下表使用本轮改动前后同机的 Release 测试程序，每组独立预热一次，再启动三个新进程，按列取中位数。启动包含 PowerShell 和 PTY。常规回放沿用原负载，另加一组明确使用 UTF-8 的中文回放。

| 指标 | [常规改前](../benchmarks/text-before.csv) | [常规改后](../benchmarks/text-after.csv) | [中文改前](../benchmarks/han-before.csv) | [中文改后](../benchmarks/han-after.csv) |
| --- | ---: | ---: | ---: | ---: |
| 可见空闲私有内存 MiB | 57.08 | 50.13 | 56.80 | 49.87 |
| 可见空闲工作集 MiB | 82.45 | 75.62 | 82.50 | 75.63 |
| 负载私有内存峰值 MiB | 59.16 | 54.77 | 82.01 | 60.48 |
| 含 Shell 的进程树空闲私有内存 MiB | 115.40 | 108.36 | 114.83 | 107.89 |
| 启动至就绪 ms | 728 | 751 | 752 | 724 |
| 60 Hz 滚屏 p50 ms | 0.942 | 0.646 | 7.641 | 0.762 |
| 120 Hz 滚屏 p50 ms | 0.767 | 0.435 | 8.721 | 0.792 |
| 120 Hz 滚屏 p95 ms | 1.861 | 0.976 | 27.068 | 1.321 |
| 120 Hz 写入至提交 p95 ms | 10.528 | 10.005 | 36.029 | 10.511 |
| 120 Hz 确认序号数（共 240） | 239 | 239 | 167 | 237 |
| 120 Hz 原位改写 p50 ms | 0.720 | 0.589 | 4.727 | 1.299 |
| 原位改写确认序号数（共 240） | 129 | 129 | 129 | 129 |
| Apace 布局次数 | 920 | 2 | 751 | 3 |
| 图集未命中次数 | 258 | 251 | 22958 | 14938 |
| 整页清空次数 | 0 | 0 | 25 | 0 |
| 局部淘汰行数 | — | 0 | — | 336 |
| 整帧软件回退次数 | 0 | 0 | 0 | 0 |
| 滚屏复用次数 | 456 | 455 | 1 | 454 |

### 如何理解结果

- 常规和中文两组均在第一条负载写入前采样空闲内存。新版六次可见空闲私有内存为 49.62–50.69 MiB。私有提交量接近 50 MiB，实际驻留工作集仍约 76 MiB，未达到 40–50 MiB 的工作集目标。两列均仅计 Glitty 宿主。进程树另计 Shell，未单独测显存。没有主动裁剪系统工作集。
- 每组按 60 Hz 滚屏、120 Hz 滚屏、120 Hz 原位改写各写入 240 次。中文每次包含 8 个固定汉字与 24 个变化汉字，每阶段覆盖 5,760 个连续码位。脚本检查 PTY 输出确实包含汉字。原版部分汉字显示缺字，新版增加微软雅黑回退。这里测的是整体实现，字形覆盖率有差异，单项优化的贡献不能直接相加。
- 渲染耗时从处理 UI 更新到 Present 返回。确认数只统计捕获的不同最新序号，多次 PTY 写入可合并到一帧。写入频率和绘制耗时不能换算为显示器帧率。常规和中文原位改写依然只有约一半写入被单独确认。启动数据受系统负载影响较大。
- 单窗格普通等宽文字复用 Apace 的字体、裁剪和基线。分屏和需要复杂排版的文本走原组件树。图集从 256 KiB 增至 400 KiB，按高度分行并保护当前批次。中文回放中每轮都没有清空图集或整帧软件回退。D3D11 减少内部工作线程，Windows 首次出现少量历史时释放未用行。后续输出仍按原历史上限扩容。

### 正确性检查

D3D11 单独开启读回后，中文回放中 439 次滚屏复用与完整重绘逐字节一致。D3D11、Vulkan 和 DX12 分别通过了中英文混排快速路径与完整排版的像素对比、分屏局部更新、强制图集重建、模拟设备丢失及三窗口共享一个设备的检查。以上验证使用本机默认缩放，未覆盖跨屏 DPI 切换。常规启动中位数增加约 23 ms，中文组减少约 28 ms，本次数据没有显示稳定的启动改善。

### 复测

```powershell
python tools/compare.py --rounds 3 --modes gpu --out target/text-after.json
python tools/compare.py --rounds 3 --modes gpu --han --out target/han-after.json
python tools/report.py target/han-after.json --csv benchmarks/han-after.csv
```

保留改动前同一负载的 JSON 时，可以给 report.py 加上 `--baseline target/han-before.json`。像素验证请单独设置 `$env:GLITTY_CHECK_GPU_SCROLL='1'` 并用 `--rounds 0` 执行中文回放。读回数据不计入上表。

## 上一轮 Windows 可见窗口的 GPU 内存优化

在 Windows 11 Pro 26200、Core Ultra 9 285H、Intel Arc 140T 上重新测量。窗口可见，1060 × 680 逻辑像素，110 × 26 字符。每种配置单独预热一次，随后运行三个独立的 Release 测试进程，按列取中位数。各配置按顺序分组测试，启动计时包含 PowerShell 和 PTY，短时波动可能来自系统负载。

### 单窗口

| 指标 | 原 Vulkan + RGBA | Vulkan + R8 | D3D11 + R8 | D3D11 相对原版 |
| --- | ---: | ---: | ---: | ---: |
| 可见空闲私有内存 MiB | 111.37 | 111.33 | 57.06 | −48.8% |
| 可见空闲工作集 MiB | 117.90 | 117.81 | 82.43 | −30.1% |
| 负载私有内存峰值 MiB | 117.16 | 116.80 | 59.52 | −49.2% |
| 启动至就绪 ms | 826 | 838 | 749 | −9.4% |
| 60 Hz 滚屏 p50 ms | 1.301 | 1.192 | 1.048 | −19.4% |
| 120 Hz 滚屏 p50 ms | 0.986 | 0.930 | 0.839 | −14.9% |
| 120 Hz 滚屏 p95 ms | 2.175 | 2.079 | 1.701 | −21.8% |
| 120 Hz 行内改写 p50 ms | 1.207 | 0.858 | 0.654 | −45.8% |
| 120 Hz 写入到滚屏确认 p95 ms | 11.03 | 10.85 | 10.61 | −3.8% |

[原版三轮](../benchmarks/d3d-before.csv) · [仅替换图集](../benchmarks/d3d-r8.csv) · [最终 D3D11](../benchmarks/d3d-final.csv)

工作集包含驻留的共享页。私有提交量反映进程承诺使用的私有内存。两项均不含 Shell，均未单独测显存。单通道图集将 512 × 512 纹理从 1 MiB 减到 256 KiB，单独换图集对宿主空闲内存影响很小。主要降幅出现在切换至 D3D11 后。后端、驱动与缓冲方式一起改变，本次测试无法分离它们各自的贡献。

120 Hz 表示写入频率，D3D11 计时截至 Present 返回，wgpu 截至提交后的非阻塞轮询。显示器报告 32 Hz。该数据不能换算成屏幕 FPS。原版与新版在 120 Hz 连续滚屏时分别确认了 237 和 239 个不同序号，共写入 240 个。行内改写均确认 129 个。正常测速关闭 GPU 读回。另行读回验证中，439 次 D3D11 滚屏复用与完整绘制逐字节一致。D3D11、Vulkan 和 DX12 均另行验证了双窗格绘制、模拟设备丢失、通过新窗口命令创建三个独立会话，以及关闭首个窗口后的图集重建与窗口大小变化。

### 同进程三窗口

三个可见窗口各运行一个独立的 PowerShell，会话通过 PID 区分。最后一个窗口就绪后等待 1.8 秒，在 0.4–1.7 秒区间内约每 60 ms 采样，先取轮内中位数再取三轮中位数。分别测试每窗口独立创建设备和共用单个设备的 D3D11 路径。计时结束后关闭首个窗口，强制剩余窗口回收并重建图集。

| Glitty 宿主总量 | [独立设备](../benchmarks/gpu-3-isolated.csv) | [共享设备](../benchmarks/gpu-3-shared.csv) | 变化 |
| --- | ---: | ---: | ---: |
| 设备及图集组数 | 3 | 1 | −2 |
| 可见空闲私有内存 MiB | 130.4 | 81.7 | −37.4% |
| 可见空闲工作集 MiB | 144.1 | 98.6 | −31.6% |

使用 Ctrl+Shift+N 或命令面板里的 New window 开启同进程窗口。单独启动多个程序进程无法共享设备。每个窗口保持自己的交换链和文档，最后一个窗口休眠或关闭才释放设备。[单窗最小化测试](../benchmarks/d3d-life.csv)的可见、休眠和恢复后私有内存为 56.9、40.5、59.3 MiB。恢复至包含后台输出的首次提交为 91.4 ms。

### 复测命令

在 Windows 原生构建环境安装下文列出的 psutil，使用未指定 WGPU_BACKEND 的终端。测试日志中的适配器名称应以 D3D11 结尾。指定 WGPU_BACKEND=vulkan 可以测当前 R8 的 wgpu 路径。报告工具默认拒绝混合图形 API。对同一型号 GPU 的不同 API 做比较时可显式传入 --allow-api-change。

```powershell
python tools/compare.py --modes gpu --rounds 3 --out target/d3d-replay.json
python tools/compare.py --windows 3 --rounds 3
python tools/compare.py --windows 3 --isolate --rounds 3
python tools/report.py target/gpu-3-shared.json --baseline target/gpu-3-isolated.json --csv target/multi.csv
python tools/compare.py --lifecycle --rounds 3
```

## 上一轮终端专用 GPU 管线

Windows 11 Pro 26200，Core Ultra 9 285H，Intel Arc 140T，Vulkan，远程显示器报告 32 Hz。旧版使用 Vello Hybrid，新版使用 Glitty 的实例化 wgpu 管线。两版均为同机 Release 构建，每种模式预热一次，轮换顺序测三轮，表内取中位数。Wry 和 Native CPU 作为对照。新版最后一轮 GPU 的首次测试因子进程计数异常被舍弃，修正宿主退出时的采样逻辑后用同一测试程序补测该轮。分轮数据可查看[旧版](../benchmarks/pipe-old.csv)和[新版](../benchmarks/pipe-new.csv)。

| 模式 | 指标 | 优化前 | 优化后 | 变化 |
| --- | --- | ---: | ---: | ---: |
| Wry | 空闲私有内存 MiB | 176.6 | 173.6 | -1.6% |
| Wry | 负载峰值 MiB | 249.7 | 249.0 | -0.3% |
| Wry | 启动 ms | 874 | 865 | -1.1% |
| Wry | 60 Hz 滚屏 p50 ms | 0.80 | 0.84 | +5.2% |
| Wry | 120 Hz 滚屏 p50 ms | 0.75 | 0.71 | -5.3% |
| Wry | 120 Hz 滚屏 p95 ms | 1.35 | 1.34 | -0.4% |
| Wry | 120 Hz 原位改写 p50 ms | 0.66 | 0.93 | +40.1% |
| Wry | 120 Hz 原位改写 p95 ms | 1.07 | 1.34 | +26.1% |
| Native CPU | 空闲私有内存 MiB | 18.5 | 18.5 | +0.2% |
| Native CPU | 负载峰值 MiB | 20.9 | 20.9 | +0.2% |
| Native CPU | 启动 ms | 673 | 688 | +2.2% |
| Native CPU | 60 Hz 滚屏 p50 ms | 3.03 | 2.81 | -7.2% |
| Native CPU | 120 Hz 滚屏 p50 ms | 2.67 | 2.75 | +2.9% |
| Native CPU | 120 Hz 滚屏 p95 ms | 4.62 | 4.81 | +4.0% |
| Native CPU | 120 Hz 原位改写 p50 ms | 0.82 | 1.02 | +25.0% |
| Native CPU | 120 Hz 原位改写 p95 ms | 1.64 | 1.82 | +11.3% |
| Native GPU | 空闲私有内存 MiB | 118.3 | 111.2 | -6.0% |
| Native GPU | 负载峰值 MiB | 133.2 | 116.9 | -12.2% |
| Native GPU | 启动 ms | 831 | 826 | -0.6% |
| Native GPU | 60 Hz 滚屏 p50 ms | 2.00 | 1.20 | -40.3% |
| Native GPU | 120 Hz 滚屏 p50 ms | 1.65 | 0.94 | -42.8% |
| Native GPU | 120 Hz 滚屏 p95 ms | 3.65 | 2.20 | -39.8% |
| Native GPU | 120 Hz 原位改写 p50 ms | 1.32 | 1.05 | -20.4% |
| Native GPU | 120 Hz 原位改写 p95 ms | 2.19 | 1.71 | -21.6% |

详细的取样范围与计时终点见[读数方法](#读数方法)。

### 最小化与恢复

另起单窗格进程，PowerShell 输出就绪标记约 1.5 秒后最小化，期间再输出一个标记。最小化 4.5 秒后恢复，计时到包含第二个标记的首次提交。新版同时检查释放事件和重建后的 GPU 绘制。可见内存取就绪后 0.4 秒到最小化前 0.1 秒。最小化内存取恢复前 0.9 到 0.1 秒。恢复后取首次提交后 0.25 到 1.1 秒。数据见[旧版](../benchmarks/life-old.csv)和[新版](../benchmarks/life-new.csv)。

| 模式 | 指标 | 优化前 | 优化后 | 变化 |
| --- | --- | ---: | ---: | ---: |
| Native GPU | 可见私有内存 MiB | 118.3 | 111.3 | -5.9% |
| Native GPU | 最小化私有内存 MiB | 118.3 | 43.6 | -63.1% |
| Native GPU | 恢复后私有内存 MiB | 119.7 | 112.9 | -5.7% |
| Native GPU | 恢复至提交 ms | 22.8 | 191.6 | +741.2% |

窗口最小化满 3 秒后，释放设备、图集和窗口纹理。恢复时重建增加约 169 ms。短暂最小化会取消回收，正常失焦不回收。此项测试每轮只做一次最小化和恢复。

### 新版三种模式

| 模式 | 轮数 | 字符网格 | 启动 ms | 空闲私有 MiB | 负载峰值 MiB | 空闲工作集 MiB | 含 Shell 空闲私有 MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Wry | 3 | 108 × 26 | 865 | 173.6 | 249.0 | 405.2 | 232.2 |
| Native CPU | 3 | 110 × 26 | 688 | 18.5 | 20.9 | 39.1 | 77.1 |
| Native GPU | 3 | 110 × 26 | 826 | 111.2 | 116.9 | 117.9 | 169.8 |

| 目标写入频率 | 模式 | 批次 p50 ms | 批次 p95 ms | 写入至确认 p95 ms | 独立确认 / 240 | 合并数 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 60 Hz 滚屏 | Wry | 0.84 | 1.33 | 15.40 | 240 | 0 |
| 60 Hz 滚屏 | Native CPU | 2.81 | 5.36 | 17.76 | 239 | 1 |
| 60 Hz 滚屏 | Native GPU | 1.20 | 2.61 | 15.95 | 240 | 0 |
| 120 Hz 滚屏 | Wry | 0.71 | 1.34 | 10.30 | 239 | 1 |
| 120 Hz 滚屏 | Native CPU | 2.75 | 4.81 | 12.99 | 238 | 2 |
| 120 Hz 滚屏 | Native GPU | 0.94 | 2.20 | 10.67 | 238 | 2 |
| 120 Hz 原位改写 | Wry | 0.93 | 1.34 | 9.69 | 129 | 111 |
| 120 Hz 原位改写 | Native CPU | 1.02 | 1.82 | 10.08 | 128 | 112 |
| 120 Hz 原位改写 | Native GPU | 1.05 | 1.71 | 9.79 | 129 | 111 |

GPU 每轮局部绘制 477 次，滚动复用 455 次，均为中位数。这里统计所有窗口绘制，包含同一序号对应的多次更新。仅在确认中间区域整体向上移动整数像素、且交换链支持双向复制时才复用。其他情况可能局部或整帧重绘，复杂效果或超出图集容量的场景可能使用软件光栅化。

追求较低常驻内存时优先 Native CPU。持续滚屏时，Native GPU 的批次耗时更低。120 Hz 是写入频率。Native GPU 的计时截至提交，Wry 截至 DOM 回执，均不测显示器实际呈现。此处内存为私有提交量，Wry 包含 WebView2 子进程。未单独测量显存。三个样本不足以判断不同硬件、字体或窗口尺寸上的表现。

### 复现资源回收与像素检查

先按下文的[复现步骤](#复现)安装依赖。设置 `GLITTY_CHECK_GPU_SCROLL` 后会同步读回每次复用的画面并与完整绘制进行逐字节比较，结果仅用于校验。此模式需要支持双向复制的交换链。硬件双窗格测试还会模拟图集耗尽，检查重建后的像素和绘制路径。

本轮 Vulkan 单独校验中，383 次滚动复用与完整重绘逐字节一致。Vulkan 和 DX12 均通过双窗格局部更新与擦除、图集耗尽重建、模拟设备丢失后转 CPU 的测试。

```powershell
python tools/compare.py --lifecycle --rounds 3
python tools/report.py target/gpu-lifecycle.json --csv target/lifecycle.csv
$env:GLITTY_CHECK_GPU_SCROLL = '1'
try { python tools/compare.py --modes gpu --rounds 0 --out target/scroll-check.json }
finally { Remove-Item Env:GLITTY_CHECK_GPU_SCROLL }
```

## 上一轮局部重绘与字形缓存优化

本次使用 Windows 11 Pro 26200、Core Ultra 9 285H、Intel Arc 140T 和 Vulkan。远程显示器报告 32 Hz。前后两版都以 Release 模式构建，每种模式分别预热一次，每种模式各计三轮，轮换启动顺序。每次启动独立进程，运行一个可见窗口和一个 PowerShell PTY。各列取三轮中位数。负值表示耗时或内存减少。Wry 作为对照保留，其波动也反映系统负载和测试噪声。

分轮数据见[优化前](../benchmarks/native-before.csv)和[优化后](../benchmarks/native-after.csv)。[上次的五轮数据](../benchmarks/windows.csv)没有原位改写阶段，本次使用重新测量的基线。

| 模式 | 指标 | 优化前 | 优化后 | 变化 |
| --- | --- | ---: | ---: | ---: |
| Wry | 空闲私有内存 MiB | 174.4 | 173.4 | -0.6% |
| Wry | 负载峰值 MiB | 248.6 | 248.7 | +0.1% |
| Wry | 启动 ms | 886 | 863 | -2.6% |
| Wry | 60 Hz 滚屏 p50 ms | 0.85 | 0.84 | -1.3% |
| Wry | 120 Hz 滚屏 p50 ms | 0.77 | 0.73 | -5.7% |
| Wry | 120 Hz 滚屏 p95 ms | 1.49 | 1.44 | -3.4% |
| Wry | 120 Hz 原位改写 p50 ms | 0.84 | 0.73 | -13.6% |
| Wry | 120 Hz 原位改写 p95 ms | 1.35 | 1.20 | -11.5% |
| Native CPU | 空闲私有内存 MiB | 18.3 | 18.5 | +1.0% |
| Native CPU | 负载峰值 MiB | 20.4 | 20.8 | +1.9% |
| Native CPU | 启动 ms | 675 | 679 | +0.7% |
| Native CPU | 60 Hz 滚屏 p50 ms | 4.10 | 3.00 | -26.9% |
| Native CPU | 120 Hz 滚屏 p50 ms | 3.82 | 2.67 | -30.1% |
| Native CPU | 120 Hz 滚屏 p95 ms | 5.64 | 4.67 | -17.3% |
| Native CPU | 120 Hz 原位改写 p50 ms | 4.29 | 1.00 | -76.7% |
| Native CPU | 120 Hz 原位改写 p95 ms | 7.05 | 1.71 | -75.8% |
| Native GPU | 空闲私有内存 MiB | 143.7 | 117.9 | -17.9% |
| Native GPU | 负载峰值 MiB | 147.5 | 133.1 | -9.8% |
| Native GPU | 启动 ms | 1024 | 839 | -18.1% |
| Native GPU | 60 Hz 滚屏 p50 ms | 3.02 | 2.00 | -33.8% |
| Native GPU | 120 Hz 滚屏 p50 ms | 2.79 | 1.65 | -40.9% |
| Native GPU | 120 Hz 滚屏 p95 ms | 4.58 | 3.19 | -30.3% |
| Native GPU | 120 Hz 原位改写 p50 ms | 3.05 | 1.29 | -57.7% |
| Native GPU | 120 Hz 原位改写 p95 ms | 6.03 | 2.07 | -65.6% |

## 优化后各模式的完整数据

| 模式 | 轮数 | 字符网格 | 启动 ms | 空闲私有 MiB | 负载峰值 MiB | 空闲工作集 MiB | 含 Shell 空闲私有 MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Wry | 3 | 108 × 26 | 863 | 173.4 | 248.7 | 405.7 | 232.2 |
| Native CPU | 3 | 110 × 26 | 679 | 18.5 | 20.8 | 39.0 | 76.6 |
| Native GPU | 3 | 110 × 26 | 839 | 117.9 | 133.1 | 124.6 | 176.6 |

| 目标写入频率 | 模式 | 批次 p50 ms | 批次 p95 ms | 写入至确认 p95 ms | 独立确认 / 240 | 合并数 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 60 Hz 滚屏 | Wry | 0.84 | 1.40 | 15.39 | 240 | 0 |
| 60 Hz 滚屏 | Native CPU | 3.00 | 5.92 | 17.83 | 240 | 0 |
| 60 Hz 滚屏 | Native GPU | 2.00 | 3.91 | 17.11 | 240 | 0 |
| 120 Hz 滚屏 | Wry | 0.73 | 1.44 | 10.47 | 238 | 2 |
| 120 Hz 滚屏 | Native CPU | 2.67 | 4.67 | 13.16 | 240 | 0 |
| 120 Hz 滚屏 | Native GPU | 1.65 | 3.19 | 11.80 | 239 | 1 |
| 120 Hz 原位改写 | Wry | 0.73 | 1.20 | 9.43 | 129 | 111 |
| 120 Hz 原位改写 | Native CPU | 1.00 | 1.71 | 10.01 | 129 | 111 |
| 120 Hz 原位改写 | Native GPU | 1.29 | 2.07 | 10.37 | 129 | 111 |

GPU 每轮有 464 次局部绘制，CPU 有 456 次局部绘制和 457 次滚动复制，均为中位数。计数对应整个窗口的绘制操作，包括同一序号的多次更新。原位改写每轮只有约 129 次不同序号确认，三种模式均出现类似合并。批次耗时下降不保证每次写入都对应一次单独呈现。

选择时应同时考虑工作负载和内存。Native CPU 的常驻成本较低，适合开多个终端。Native GPU 在连续滚动时批次耗时更低。GPU 的保留纹理和图集仍有开销。原位改写时 CPU 可直接提交局部像素，而 GPU 仍需将一帧复制到交换链。三个模式的内存开销和延迟都受系统、驱动、字体以及窗口尺寸影响。

### 读数方法

- 统一使用 1060 × 680 逻辑像素、默认字体和主题。两个布局的边距及字体测量略有差异，每行输出均短于两者的列宽。没有打开设置窗口。Wry 复用测试专用的 WebView2 配置目录，独立于用户目录。
- 启动计时从创建宿主进程前，到首次确认 PowerShell 写入的 `GLITTY_READY`。包含 Rust 测试入口、渲染器初始化、PTY 和 `powershell.exe -NoProfile -NonInteractive` 启动。衡量预热后的新进程启动，不代表首次安装或冷启动。
- 每约 60 ms 采样一次私有提交内存和工作集。Wry 包括宿主和 6 个 WebView2 子进程，Native 只包括宿主。空闲值取就绪 400 ms 后至首条输出前 100 ms 的中位数。负载峰值取三段连续输出期间的最大采样值。私有提交量与实际驻留物理内存不同，工作集求和会重复计算共享页。最后一列另含 Shell 和其余后代进程。没有单独统计 GPU 显存、驱动或系统合成器开销。
- 写入器用 Stopwatch 和短自旋控制间隔，避免 Windows 定时器将相邻输出集中写入。它会占用部分 CPU。先以每秒 60、120 次各追加 240 行带序号、时间戳和中英文的文本，再以每秒 120 次在同一行用回车覆盖 240 次。原始 JSON 中场景编号 121 表示原位改写，频率为 120 Hz。批次耗时从处理脏状态开始，Wry 到 DOM 补丁回执，Native CPU 到像素提交，Native GPU 到交换链提交后完成一次非阻塞轮询。GPU 正式测速不读回像素。每轮先对独立确认的批次计算 p50、p95，再对各轮取中位数。
- 写入至确认还包含 PTY、中间队列和调度等待。每次只记画面上最新的不同序号。多个序号合并进一次更新时，只计最新一条的延迟。这些序号仍可保留在终端缓冲中。脚本验证每段最后一条都已确认。
- **确认时间不能换算成屏幕 FPS。** Wry 的回执不包含后续浏览器光栅化与合成，GPU 提交也不等于 GPU 完成。应优先在同一实现内比较，实际呈现节奏和按键到显示的延迟需要另行测量。

### 复现

在 Windows 源码根目录使用 Python 3.10 或更新版本运行。会依次短暂显示 12 个测试窗口，请让它们按默认尺寸运行。程序拒绝把软件适配器或 CPU 回退记入 GPU 组。没有可用硬件时可加 `--modes wry cpu`。

```powershell
python -m pip install --target target/bench-py psutil==7.2.2
python tools/compare.py --rounds 3
python tools/report.py
```

`target/renderer-results.json` 包含预热、每次确认和内存采样，`target/renderer-trials.csv` 只保留正式轮次。使用 `python tools/report.py target/native-after.json --baseline target/native-before.json` 可对比两次同规格的测试文件。需要从各自的版本分别生成同样包含三段负载的原始 JSON。

可独立运行下面的硬件测试。该测试从交换链读回双窗格像素，将一行文字改写后恢复，两次都与全量重绘逐像素比较，然后模拟设备丢失并检查原会话。Windows 下 Intel Arc 140T 的 Vulkan 和 DX12 均已通过此测试，性能表只使用 Vulkan。

```powershell
$env:GLITTY_TEST_GPU_FAILOVER = '1'
try { cargo test --locked --release -p glitty --bin glitty native_renders_pty_cells -- --nocapture }
finally { Remove-Item Env:GLITTY_TEST_GPU_FAILOVER }
```

CPU 的滚动复用校验可单独执行。每次复用后再做一次全量绘制，逐通道比较，随后恢复复用结果继续滚动。这个模式会增加开销，仅用于检查正确性。

```powershell
$env:GLITTY_COMPARE = 'cpu'
$env:GLITTY_CHECK_SCROLL = '1'
try { cargo test --locked --release -p glitty --bin glitty compare_renderers -- --ignored --nocapture }
finally { Remove-Item Env:GLITTY_COMPARE,Env:GLITTY_CHECK_SCROLL }
```

## Windows 四窗格刷新基准（历史数据）

下方基准只统计 Wry 宿主，窗口、会话数和内存口径均不同，请与上方单窗格实测分开解读。


在 Glitty 根目录的 PowerShell 中运行。每次测试启动一个隐藏的 WebView2 和四个 PowerShell 会话。三个窗格输出八行中文后静止，一个以每秒 60 次的目标速率输出 240 行带编号的文本。

```powershell
$env:GLITTY_BENCH = '1'
try { 1..3 | ForEach-Object { cargo test --locked --release -p glitty webview_renders -- --nocapture } }
finally { Remove-Item Env:GLITTY_BENCH }
```

同一台 Windows 机器上各三次，以下按运行顺序列出。第二组在启用未变化窗格快照复用及省略默认行尾空格后、引入 Shell 集成前测量。

| 指标 | 原版 | 优化后 |
|---|---|---|
| 刷新 p50，µs | 1119 / 819 / 965 | 1052 / 861 / 844 |
| 刷新 p95，µs | 1922 / 1519 / 1683 | 1657 / 1524 / 1425 |
| 超过 16.67 ms 的批次 | 0 / 0 / 0 | 0 / 0 / 0 |
| 宿主峰值工作集，字节 | 40108032 / 40235008 / 40251392 | 40366080 / 40366080 / 40386560 |
| 累计更新脚本，字节 | 472878 / 488018 / 478072 | 418442 / 422675 / 439298 |
| 合并的中间序号，次 | 2 / 1 / 1 | 3 / 0 / 1 |

三次 p95 的中位数从 1.683 ms 降至 1.524 ms，脚本字节数中位数减少约 12%。峰值工作集略增。三个样本不足以判断所有工作负载的性能。

计时从 Rust 刷新开始，到收到 Glory DOM 更新确认结束，包含初始绘制。宿主峰值取自 PeakWorkingSet64，不含 WebView2 和 Shell 子进程。MutationObserver 记录每次更新中可见的最大序号，合并可能发生于 PTY、事件合并和 DOM 更新任一阶段。未测键盘到显示器延迟或实际显示器丢帧。

## 集成 P1 后复测

相同负载下的三轮结果如下。这里比较整个桌面版本，包含 PTY 读取、Shell 解析和界面的变化，无法将差异单独归因于某项优化。

| 轮次 | 批次 | p50，µs | p95，µs | 超过 16.67 ms | 脚本字节 | 宿主峰值字节 | 合并序号 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 363 | 696 | 1274 | 0 | 456832 | 36323328 | 0 |
| 2 | 361 | 750 | 1345 | 0 | 453920 | 36323328 | 1 |
| 3 | 342 | 782 | 1464 | 0 | 440539 | 36327424 | 3 |

## 缩放回归

```powershell
try {
  foreach ($scale in '1','1.5','2') {
    $env:GLITTY_SCALE = $scale
    cargo test --locked --release -p glitty webview_renders
  }
} finally { Remove-Item Env:GLITTY_SCALE }
```

以 devicePixelRatio 除以 Tao 窗口缩放因子，测得三档分别为 1.020、1.530、2.040，相对首档为 1、1.5、2。测试要求相对请求值的误差小于 2.5%。在每档 WebView2 页面缩放下检查中文宽度、真实选区文字和颜色、光标与输入锚点位置。另需在 Windows 显示设置的 100%、150%、200% 下人工验收。每档在两个窗格中用中文输入法输入、取消和提交，确认候选窗跟随行首及行尾光标，文字仅提交一次。拖选中英文混排行，并比对复制结果。保持窗口可见，在持续输出下用显示帧跟踪工具检查实际呈现间隔。

## Command suggestion replay

On Windows, run both commands on the same GPU and compare the medians after warmup.

```powershell
python tools/compare.py --modes gpu --rounds 3 --hints on
python tools/compare.py --modes gpu --rounds 3 --hints off
```

The final phase replaces the in-place workload with 60 prompt updates at 20 Hz.
The fixture cycles through prefixes of `kubectl` and records how many sampled
frames actually show a suggestion. Check `hint_frames`, `p95_local`, `layouts`
and `fallbacks`. The latter two count the whole run. The native grid draws
simple ASCII hints in dim upright text with a separate beam. Complex scripts
and terminal styling continue through the shaped renderer.
