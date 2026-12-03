# Collector 项目规则

## 编译前装依赖、编译后清理（空间优先，不在乎下次编译时长；Windows 和 macOS 通用）

C 盘只有 64 GB，发布版编译（LTO）峰值要约 2.5 GB 空闲空间，所以每次编译完都要清掉垃圾文件和缓存。用户要求（2026-12-02）：不考虑下次编译的时长，每次编译完尽量把缓存全删掉，让 C 盘回到编译前的空闲水平（约 13 GB）。用户要求（2026-12-03）：编译前自动补齐依赖、编译后自动清理，自动按系统选脚本，静默执行。

- **统一入口** `scripts/lifecycle.mjs`：`setup`（编译前）→ Windows `scripts/setup.ps1` / macOS `scripts/setup.sh`；`clean`（编译后）→ Windows `scripts/clean.ps1` / macOS `scripts/clean.sh`；`wrap build|dev` = setup → `tauri build|dev` → clean（失败也清理）。
- **setup**：只装缺的、最小的：Windows 是 VS Build Tools（只含 MSVC + Win11 SDK，ARM64 加 Clang，`--nocache`，唯一要管理员的一步）、WebView2、rustup `--profile minimal`、便携版 Node LTS（`%LOCALAPPDATA%\Programs\nodejs`）；macOS 是 Xcode 命令行工具、rustup minimal、Node LTS（`~/.local/node`）。两边都会 `npm ci`（`node_modules/.collector-setup` 里的 lock 哈希变了才装）和下载缺的 ffmpeg。一切就绪时不输出。全新系统还没有 Node 时：Windows 双击 `scripts\setup.cmd`，macOS 运行 `bash scripts/setup.sh`。
- **自动执行的地方**：
  - `npm run build`：`prebuild` / `postbuild`。`npm run tauri:build`、`npm run tauri:dev`：`lifecycle.mjs wrap`。`npm run deploy:win`：`deploy.ps1` 先调 `setup.ps1`，编译后调 `clean.ps1 -All`（连安装包一起删；`npm run clean:win` 同此）。
  - tauri 的 `beforeBuildCommand` 里再跑的 `npm run build` 带 `TAURI_ENV_*` 变量，`lifecycle.mjs` 见到就跳过（外层 wrap 已负责）。
  - Claude 在本项目里运行编译命令（`cargo build/check/test/clippy/run`、`tauri build/dev`、`vite build` 等）时，钩子 `scripts/claude-build-hook.mjs`：PreToolUse 跑 setup，PostToolUse 和 PostToolUseFailure 跑 clean。自带 setup/清理的命令（上面的 npm 脚本、deploy、clean）钩子会跳过。
  - 用 `run_in_background` 启动的编译，钩子的清理不会处理（触发时编译还没结束），编译完成后要手动运行一次 `npm run clean:post`。
  - 用户自己在终端直接运行的 `cargo …` / `npx tauri …` 没有钩子可挂，请用上面的 npm 脚本。
  - `wrap` 的命令行不能写成 `wrap tauri build`：清理脚本靠命令行里的 `tauri build` 判断编译是否在进行，会把包装进程自己当成编译。
- 清理规则（`clean.ps1` 和 `clean.sh` 相同；`--quiet`/`-Quiet` 只输出一行汇总）：
  - **总是删除**开发用不到的东西：`dist`、`target/release` 里的 `incremental`、`examples`、`collector.d`、`collector.pdb`、`seed` 副本、旧的 `ffprobe.exe`。
  - **编译缓存也总是删除**：`target/debug`，以及 `target/release` 的 `deps`、`build`、`.fingerprint`。下次编译是完整编译。
  - **依赖缓存**（两种模式都清，`-KeepCache` 跳过）：`~/.cargo/registry/src` 下解压出来的 crate 源码（下次编译从 `registry/cache` 重新解压，不用联网），以及 npm 下载缓存（`npm cache clean --force`）。`registry/cache` 本身保留，否则离线编译不了。
  - **不删的情况**：有编译正在进行（cargo、rustc、`tauri build`、`vite build`）时什么都不删；`tauri dev` 或调试版 `collector.exe` 在运行时保留 `target/debug`。安装包 `target/release/bundle` 不删。
  - 想先看会删什么：`node scripts/lifecycle.mjs clean --dry-run`（Windows 也可 `powershell -File scripts/clean.ps1 -DryRun`）。`npm run setup -- --dry-run` 列出会安装什么。
- **删除只走固定白名单**：清理逻辑只能删 `dist`、`src-tauri/target` 下点名的路径，以及 `~/.cargo/registry/src` 的直接子目录；setup 只删它自己的下载临时目录（`%TEMP%\collector-setup` / `$TMPDIR/collector-setup`）。不要在项目里写通配符或递归扫描式的删除（PowerShell 5.1 下 `-LiteralPath` 配 `-Include` 会被忽略，曾经因此删光整个工作区）。新的删除逻辑先 `-DryRun`，再看 `git status`。
- 除上面两种依赖缓存外，项目以外的东西（系统文件、系统缓存、临时文件夹、其他软件等）要删，先问用户；当前账号没有管理员权限，系统文件不放进自动清理。
- `scripts/*.ps1` 只用 ASCII 字符：Windows PowerShell 5.1 会把没有 BOM 的脚本按 ANSI 读，中文注释会吞掉下一行。
- `scripts/*.sh` 要兼容 macOS 自带的 bash 3.2，行尾固定 LF（`.gitattributes`）。
- **Windows 编译要 MSVC 环境**：本机 VS 的实例注册信息丢失（`vswhere` 返回空），rustc 自己找不到 `link.exe`。`lifecycle.mjs wrap` 和 `deploy.ps1` 会导入 `vcvars`（要先把 `Microsoft Visual Studio\Installer` 放进 PATH，vcvars 内部调用 vswhere）。Claude 直接跑 `cargo` 会失败，用 PowerShell 先导入 vcvars 再运行；Git Bash 里的 `link` 是 GNU 的同名工具，也会挡住 MSVC。
- PowerShell 里调用 `npm` 要经 `cmd.exe`：`npm` 可能解析成 `npm.ps1`，它的 stderr 警告在 `$ErrorActionPreference = "Stop"` 下会变成终止错误。

## 代码结构与命名

- 结构见 README「代码结构」。Tauri 命令按功能放在各模块的 `commands.rs`（或模块本身），`lib.rs` 只做模块声明、初始化和命令注册。
- 改 Tauri 命令名要同时改前端 `lib/ipc.ts`（按名字调用）。**不要改**：数据库表/列名、settings 表的键名、`app_data` 下的目录名——它们关系到已有数据和 seed。
- Rust 可单测的核心逻辑与命令分开命名（`*_impl`、`run_*`）；前端 `views/`、`components/` 用 PascalCase，`lib/` 用 camelCase；脚本 kebab-case，跨平台成对脚本同名不同扩展名。
