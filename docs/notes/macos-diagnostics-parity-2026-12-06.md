# macOS 诊断能力对齐（2026-12-06）

## 为什么做这件事

12-04~12-06 那批 52 个提交是在另一台机器上写的、经 `pull --rebase` 进来的，macOS 侧此前
只在 CI 里编译过。本机实测（`npm run verify:local` 31 步全绿、`cargo test` 1939 通过）
没抓到失败 —— 但**审计发现"绿"的成因不是"没问题"，而是"没有判据"**：

| 位置 | 现象 | 后果 |
|---|---|---|
| `mem_diag.rs` 的 `sample_cheap()` | 非 Windows 直接返回 `MemSample::default()` | 分配失败钩子写出的现场，除 `peak_ws` 全是 `-` |
| `mem_diag.rs` 的 `macos_sample()` | 只填 `getrusage.ru_maxrss` | 5 分钟一格的 `RUNTIME_MEM` 行只有一个数 |
| `mem_diag.rs` 的 `watchdog_tick()` | 整函数 `#[cfg(target_os = "windows")]` | macOS 上「提交/压力见底先留一行」从未点亮 |
| `under_commit_low` / `under_commit_pressure` | 依赖 `sys_avail_commit` | 该列在 macOS 恒为 `None` ⇒ 两条判据恒 false |
| `child_webview_tree()` / `system_top_processes()` | 非 Windows 返回 `None` | macOS 的 HANG 现场没有"谁在吃内存" |
| `panic_stack.rs` | 非 Windows 写死 `frames=0` | 新做的 32 帧栈在 macOS 上是空功能 |
| `event_log.rs` | 非 Windows 只打 `skip=not_windows` | macOS 拿不到"上一次是不是被系统杀掉" |

## 改了什么

1. **macOS 原生读数（零堆分配）**：`mem_diag::macos` 直接用 `libc` 已有的 mach 接口 +
   `#[link(name = "proc")]` 的 libproc（**没有新增 crate**）。列映射：
   - `ws` ← `proc_pid_rusage(RUSAGE_INFO_V2).ri_resident_size`
   - `commit` ← `ri_phys_footprint`（Jetsam 口径；它**常常小于常驻**，因为干净的
     file-backed 页算常驻不算脚印，所以自洽判据不能写成"脚印 ≥ 常驻"）
   - `avail_commit` ← `(free + inactive + purgeable) × page`（可回收页，近似值）
   - `total_commit` ← `sysctl hw.memsize`；`commit_used` ← `(active + wired + compressor) × page`
   - `handles` ← `PROC_PIDTBSDINFO.pbi_nfiles`（macOS 没有 GDI/USER，那四列保持 `-`）
2. **压力判据两端同形**：`platform_pressure_level()` 读
   `kern.memorystatus_vm_pressure_level`（1 正常 / 2 警告 / 4 危急），
   `pressure_forecast` / `pressure_critical` 把"提交余量"与"内核压力"取**或**。
   为什么不能只折成字节：macOS 没有页文件提交上限，内存被压缩走时"可回收页"看着还够。
3. **进程树与 top-N**：`proc_listallpids` + `PROC_PIDTASKINFO` 还原
   WebContent / Networking / GPU 子树（按 ppid，复用已有的 `subtree_pids` 纯函数），
   CPU 纳秒 ×10 折成与 Windows 一致的 100ns 单位。口径差异写在函数头：
   macOS 的字节列是**常驻**，不是 `PrivateUsage`。
4. **panic 栈**：`backtrace()`（libSystem 自己导出，不带 `-lexecinfo`）+
   `_dyld_get_image_header(0)` 取主映像头地址，产出与 Windows 同形的 `f0=+0x…` 相对偏移
   （dSYM 可离线解析）；`tid` 用 `pthread_threadid_np`。
5. **系统级异常窗口**：`event_log::capture_macos_crash_reports` 只读
   `~/Library/Logs/DiagnosticReports/*.ips`（最近一份→最旧，硬上限 8 份、单份只扫前 256 KiB、
   落盘 64 KiB），写入 `logs/gosslan-crashreports.log` 并进诊断包。
   **不走 `log show`**：那条路要起子进程 + 统一隐私授权弹窗。

## 实测（本机，2026-12-06）

- `cargo test --features bluetooth --lib`：1952 条在跑，0 failed
- 渲染出的真实现场行（macOS 上第一次不再是"只有峰值"）：
  `ws=11MiB peak_ws=11MiB commit=3MiB avail_commit=5916MiB total_commit=16384MiB load=63%
  handles=25 commit_used=9931MiB top_cov=521/782`（`gdi/user/paged/nonpaged` 诚实为 `-`）
- 真实磁盘满量具（`#[ignore]`，`hdiutil` 挂 8 MiB 盘）：写到 8126464 字节失败，
  `classify_write_failure` 给出 `DISK_FULL` ⇒ macOS 的 ENOSPC 归类有真机证据

## 新判据（都做过"拆线必红"注入）

- `mem_diag::tests::macos_readings::rendered_line_has_no_dash_on_the_columns_macos_can_read`
  —— 拆掉 `sys_avail_commit` 的赋值立刻红（**判据本身也被修过两次**：
  ① 用 `contains("commit=-")` 会被 `tree_commit=-` 误伤；② `&str == String` 在 Rust 里
  **静默为 false**，比较必须写 `.as_str()`，否则这条判据永远绿）
- `panic_stack::tests::macos_frames_are_relative_to_the_main_image` —— 摘掉
  `append_macos(out)` 立刻红
- `event_log::macos_tests::collector_keeps_only_the_window_and_the_report_files` ——
  窗口过滤、扩展名过滤、头/信号/终止原因解析同一条用例

## 仍是边界（别当成已解决）

- **BLE 外设（macOS 独占的 GATT server）仍没有真链路**：只有状态码分类的单测。
  同机双实例 central↔peripheral 的手工脚本需要签名 `.app`（裸二进制会触发 TCC SIGABRT）。
- **Linux/Android 仍无栈帧**（`frames=0`）：那一侧没有归档符号的链路，记地址也解析不回来。
- `.ips` 只取前 256 KiB：极端情况下 `signal` 不在前半段就写 `-`（不会猜）。
