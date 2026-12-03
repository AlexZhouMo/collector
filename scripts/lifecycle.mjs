// 编译生命周期的跨平台入口：编译前装依赖（setup），编译后清理（clean），自动按操作系统选脚本。
//
//   node scripts/lifecycle.mjs setup [--dry-run]                 # Windows: setup.ps1；macOS: setup.sh
//   node scripts/lifecycle.mjs clean [--dry-run] [--keep-cache] [--quiet]
//                                                               # Windows: clean.ps1；macOS: clean.sh
//   node scripts/lifecycle.mjs wrap <build|dev> [参数...]         # setup → tauri build/dev → clean（失败也清理）
//   （不写成 `wrap tauri build`：命令行里出现 `tauri build` 会被清理脚本当成编译还在进行。）
//
// package.json 的 prebuild/postbuild、tauri:build、tauri:dev 都经由这里；Claude 启动的编译由
// scripts/claude-build-hook.mjs 调用同样的函数。全新系统上还没有 Node 时，直接运行
// scripts/setup.cmd（Windows）或 bash scripts/setup.sh（macOS）。
//
// 静默：一切就绪时 setup 不输出任何内容；clean 只输出一行汇总。
import { spawn, spawnSync } from "node:child_process";
import { existsSync, readdirSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const WIN = process.platform === "win32";
const MAC = process.platform === "darwin";

// tauri build/dev 的 beforeBuildCommand / beforeDevCommand 运行时带这些变量；此时外层的 wrap
// 已经做过 setup，结束后也会清理，里面的 prebuild/postbuild 不再重复（也避免 npm ci 改动正在用的 node_modules）。
const INSIDE_TAURI = Boolean(process.env.TAURI_ENV_PLATFORM || process.env.TAURI_ENV_ARCH);

const PS_FLAGS = { "--dry-run": "-DryRun", "--keep-cache": "-KeepCache", "--quiet": "-Quiet" };

function command(task, args) {
  if (WIN) {
    const flags = args.map((a) => PS_FLAGS[a] ?? a);
    return ["powershell.exe", ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
      "-File", join(ROOT, "scripts", `${task}.ps1`), ...flags]];
  }
  return ["/bin/bash", [join(ROOT, "scripts", `${task}.sh`), ...args]];
}

/**
 * 运行 setup 或 clean。capture=true 时收集输出（给钩子用），否则直接打到终端。
 * 返回 { status, output }；不支持的系统返回 status 0 并跳过。
 */
export function runTask(task, args = [], { capture = false } = {}) {
  if (!WIN && !MAC) return { status: 0, output: `${task}: skipped on ${process.platform}` };
  const [cmd, argv] = command(task, args);
  const r = spawnSync(cmd, argv, {
    cwd: ROOT,
    env: toolchainEnv(),
    stdio: capture ? ["ignore", "pipe", "pipe"] : "inherit",
    encoding: "utf8",
    windowsHide: true,
  });
  const output = capture ? `${r.stdout ?? ""}${r.stderr ?? ""}`.trim() : "";
  return { status: r.status ?? 1, output: output || (r.error ? String(r.error.message) : "") };
}

// Windows：导入 vcvars 的 MSVC 环境（PATH / LIB / INCLUDE…）。VS 的实例注册信息丢失时
// （vswhere 返回空），rustc 自己找不到 link.exe，只有 vcvars 还能设好；vcvars 内部要调用
// vswhere，所以先把 VS Installer 目录放进 PATH。已在开发者命令行里（有 VCINSTALLDIR）时不动。
function setEnv(env, name, value) {
  const key = Object.keys(env).find((k) => k.toLowerCase() === name.toLowerCase());
  if (key && key !== name) delete env[key];
  env[name] = value;
}

let msvcCache;
function msvcEnv() {
  if (msvcCache !== undefined) return msvcCache;
  msvcCache = {};
  if (!WIN || process.env.VCINSTALLDIR) return msvcCache;
  const arch = process.env.PROCESSOR_ARCHITEW6432 || process.env.PROCESSOR_ARCHITECTURE;
  const bat = arch === "ARM64" ? "vcvarsarm64.bat" : "vcvars64.bat";
  const bases = [process.env["ProgramFiles(x86)"], process.env.ProgramFiles]
    .filter(Boolean).map((p) => join(p, "Microsoft Visual Studio"));
  let found;
  for (const base of bases) {
    if (!existsSync(base)) continue;
    for (const ver of readdirSync(base)) {
      const verDir = join(base, ver);
      if (!statSync(verDir).isDirectory()) continue;
      for (const edition of readdirSync(verDir)) {
        const p = join(verDir, edition, "VC", "Auxiliary", "Build", bat);
        if (!found && existsSync(p)) found = p;
      }
    }
  }
  if (!found) return msvcCache;
  const env = { ...process.env };
  const installer = join(process.env["ProgramFiles(x86)"] || "", "Microsoft Visual Studio", "Installer");
  setEnv(env, "Path", `${installer};${env.Path ?? env.PATH ?? ""}`);
  const r = spawnSync(process.env.ComSpec || "cmd.exe", ["/d", "/s", "/c", `""${found}" >nul && set"`], {
    env, encoding: "utf8", windowsHide: true, windowsVerbatimArguments: true,
  });
  if (r.status !== 0) return msvcCache;
  for (const line of r.stdout.split(/\r?\n/)) {
    const i = line.indexOf("=");
    if (i > 0) msvcCache[line.slice(0, i)] = line.slice(i + 1);
  }
  return msvcCache;
}

// setup 刚装好的 Rust / Node 在当前终端的 PATH 里还没有（安装程序只改了用户配置），
// 子进程按默认位置补上，tauri 才找得到 cargo。Windows 上再带上 MSVC 环境。
export function toolchainEnv({ msvc = false } = {}) {
  const env = { ...process.env };
  if (msvc) for (const [k, v] of Object.entries(msvcEnv())) setEnv(env, k, v);
  const key = Object.keys(env).find((k) => k.toLowerCase() === "path") ?? "PATH";
  const parts = (env[key] ?? "").split(delimiter).filter(Boolean);
  const cargoBin = join(process.env.CARGO_HOME || join(homedir(), ".cargo"), "bin");
  const nodeDir = WIN
    ? join(process.env.LOCALAPPDATA || join(homedir(), "AppData", "Local"), "Programs", "nodejs")
    : join(homedir(), ".local", "node", "bin");
  for (const dir of [nodeDir, cargoBin]) {
    if (existsSync(dir) && !parts.some((p) => p.toLowerCase() === dir.toLowerCase())) parts.unshift(dir);
  }
  env[key] = parts.join(delimiter);
  return env;
}

async function wrap(args) {
  if (!["build", "dev"].includes(args[0])) {
    console.error("用法：node scripts/lifecycle.mjs wrap <build|dev> [参数...]");
    return 2;
  }
  const setup = runTask("setup");
  if (setup.status !== 0) return setup.status;

  // 直接用 node 跑 tauri.js（不经 .cmd/shell），这样清理脚本的「编译进行中」检测能认出命令行里的 `tauri.js build`。
  const tauriJs = join(ROOT, "node_modules", "@tauri-apps", "cli", "tauri.js");
  const child = spawn(process.execPath, [tauriJs, ...args], {
    cwd: ROOT, env: toolchainEnv({ msvc: true }), stdio: "inherit",
  });
  // Ctrl+C 同时发给前台的所有进程：这里不退出，等 tauri 收尾后再清理。
  const ignore = () => {};
  process.on("SIGINT", ignore);
  process.on("SIGTERM", () => child.kill("SIGTERM"));
  const code = await new Promise((res) => {
    child.on("exit", (c, sig) => res(c ?? (sig ? 130 : 1)));
    child.on("error", () => res(1));
  });

  // 空间优先：编译成功与否都清理（下次是完整编译）。
  runTask("clean", ["--quiet"]);
  return code;
}

async function main() {
  const [task, ...args] = process.argv.slice(2);
  if (task === "wrap") return wrap(args);
  if (task !== "setup" && task !== "clean") {
    console.error("用法：node scripts/lifecycle.mjs <setup|clean|wrap> [参数...]");
    return 2;
  }
  if (INSIDE_TAURI) return 0;
  return runTask(task, task === "clean" && !args.length ? ["--quiet"] : args).status;
}

const same = (a, b) => (WIN ? a.toLowerCase() === b.toLowerCase() : a === b);
if (process.argv[1] && same(fileURLToPath(import.meta.url), resolve(process.argv[1]))) {
  process.exitCode = await main();
}
