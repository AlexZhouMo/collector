# Collector 项目规则

## 编译后自动清理（空间优先，不在乎下次编译时长）

C 盘只有 64 GB，发布版编译（LTO）峰值要约 2.5 GB 空闲空间，所以每次编译完都要清掉垃圾文件和缓存。用户要求（2026-12-02）：不考虑下次编译的时长，每次编译完尽量把缓存全删掉，让 C 盘回到编译前的空闲水平（约 13 GB）。

- **部署**：用 `npm run deploy:win`（`scripts/deploy.ps1`）。编译、清理、启动一步完成，不用另外清理。
- **其他编译之后**（`cargo build/check/test/clippy/run`、`npm run build`、`npm run tauri:build`、`tauri dev` 等）：运行 `npm run clean:post`（`scripts/deploy.ps1 -PostBuild`）。
  - Claude 在本项目里运行这些命令时，PostToolUse 钩子 `scripts/post-build-clean.mjs` 会自动执行这一步。
  - `npm run tauri:build` 结束后由 npm 的 `posttauri:build` 自动执行。
  - 用 `run_in_background` 启动的编译，钩子不会处理（触发时编译还没结束），编译完成后要手动运行一次 `npm run clean:post`。
- `-PostBuild` 的规则：
  - **总是删除**开发用不到的东西：`dist`、`target/release` 里的 `incremental`、`examples`、`collector.d`、`collector.pdb`、`seed` 副本、旧的 `ffprobe.exe`。
  - **编译缓存也总是删除**：`target/debug`，以及 `target/release` 的 `deps`、`build`、`.fingerprint`。下次编译是完整编译。
  - **依赖缓存**（部署和 `-PostBuild` 都清，`-KeepCache` 跳过）：`~/.cargo/registry/src` 下解压出来的 crate 源码（下次编译从 `registry/cache` 重新解压，不用联网），以及 npm 下载缓存（`npm cache clean --force`）。`registry/cache` 本身保留，否则离线编译不了。
  - **不删的情况**：有编译正在进行（cargo、rustc、`tauri build`、`vite build`）时什么都不删；`tauri dev` 或调试版 `collector.exe` 在运行时保留 `target/debug`。安装包 `target/release/bundle` 不删。
  - 想先看会删什么，加 `-DryRun` 预览：`powershell -File scripts/deploy.ps1 -PostBuild -DryRun`。
- **删除只走固定白名单**：清理逻辑只能删 `dist`、`src-tauri/target` 下点名的路径，以及 `~/.cargo/registry/src` 的直接子目录。不要在项目里写通配符或递归扫描式的删除（PowerShell 5.1 下 `-LiteralPath` 配 `-Include` 会被忽略，曾经因此删光整个工作区）。新的删除逻辑先 `-DryRun`，再看 `git status`。
- 除上面两种依赖缓存外，项目以外的东西（系统文件、系统缓存、临时文件夹、其他软件等）要删，先问用户；当前账号没有管理员权限，系统文件不放进自动清理。
- `scripts/*.ps1` 只用 ASCII 字符：Windows PowerShell 5.1 会把没有 BOM 的脚本按 ANSI 读，中文注释会吞掉下一行。
