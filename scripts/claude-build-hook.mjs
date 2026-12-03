// Claude Code 钩子（Bash | PowerShell），注册在 .claude/settings.json，Windows / macOS 通用：
//   PreToolUse          Claude 运行编译命令前：装好缺的依赖（scripts/lifecycle.mjs setup）。一切就绪时不输出。
//   PostToolUse         编译结束后：清理（lifecycle.mjs clean → Windows clean.ps1 / macOS clean.sh）。
//   PostToolUseFailure  编译失败也清理（空间优先）。
//
// 跳过：不是编译的命令；自己会做 setup/清理的命令（npm run build / tauri:build / tauri:dev、
// deploy、clean、setup、lifecycle.mjs）；用 run_in_background 启动的编译的「编译后」一步
// （钩子触发时编译还没结束，编译完要手动 npm run clean:post）。
import { runTask } from "./lifecycle.mjs";

const BUILD = /\bcargo(\.exe)?\s+(\+\S+\s+)?(build|b|check|c|test|t|clippy|run|r|bench|doc)\b|\btauri(\.cmd|\.js)?\s+(build|dev)\b|\bvite(\.cmd|\.js)?\s+build\b/;
// 这些命令自带 setup 和清理；先从命令里去掉，剩下部分若仍有编译（如 `npm run build && cargo test`）再处理。
const SELF_HANDLED = /\bnpm\s+run\s+(build|tauri:build|tauri:dev|deploy:win|clean:win|clean:post|setup)\b|\S*deploy\.ps1\S*|\S*lifecycle\.mjs(\s+(setup|clean|wrap\s+(build|dev)))?|\S*setup\.(ps1|sh|cmd)\S*|\S*clean\.(ps1|sh)\S*/g;

let raw = "";
for await (const chunk of process.stdin) raw += chunk;

let input;
try {
  input = JSON.parse(raw.replace(/^﻿/, ""));
} catch {
  process.exit(0);
}
const event = String(input?.hook_event_name ?? "PostToolUse");
const cmd = String(input?.tool_input?.command ?? "");
if (!BUILD.test(cmd.replace(SELF_HANDLED, " "))) process.exit(0);

function reply(systemMessage, context) {
  console.log(JSON.stringify({
    systemMessage,
    hookSpecificOutput: { hookEventName: event, additionalContext: context },
  }));
}

if (event === "PreToolUse") {
  const r = runTask("setup", [], { capture: true });
  if (r.status !== 0) {
    reply(`编译前依赖安装失败（exit ${r.status}）。`, `scripts/lifecycle.mjs setup failed before this build:\n${r.output}`);
  } else if (r.output) {
    reply("编译前已安装缺少的依赖。", `scripts/lifecycle.mjs setup installed missing tools before this build:\n${r.output}`);
  }
  process.exit(0);
}

// PostToolUse / PostToolUseFailure
if (input?.tool_input?.run_in_background) process.exit(0);
const r = runTask("clean", ["--quiet"], { capture: true });
const last = r.output.split(/\r?\n/).filter(Boolean).pop() ?? "";
const freed = /freed ([\d.,]+) MB/.exec(last)?.[1];
const summary = r.status !== 0
  ? `编译后清理失败（exit ${r.status}）。`
  : /skipped/.test(last)
    ? "编译后清理跳过：还有编译在进行。"
    : `编译后清理：释放 ${freed ?? "0"} MB。`;
reply(summary, `post-build cleanup (scripts/lifecycle.mjs clean) ran after this build:\n${r.output}`);
