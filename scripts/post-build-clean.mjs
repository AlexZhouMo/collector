// Claude Code PostToolUse hook (Bash | PowerShell): after Claude runs a build command in this
// project, run the post-build cleanup (scripts/deploy.ps1 -PostBuild). See the -PostBuild notes
// in that script for what it deletes and what it keeps. Registered in .claude/settings.json.
//
// Skipped for: commands that are not builds, deploy/clean runs (they clean by themselves), and
// commands started with run_in_background (the build is still running when this fires).
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const BUILD = /\bcargo(\.exe)?\s+(\+\S+\s+)?(build|b|check|c|test|t|clippy|run|r|bench|doc)\b|\btauri(\.cmd)?\s+(build|dev)\b|\btauri:(build|dev)\b|\bvite(\.cmd)?\s+build\b|\bnpm\s+run\s+build\b/;
const SELF_CLEANING = /deploy\.ps1|deploy:win|clean:win|clean:post|-PostBuild\b/;

let raw = "";
for await (const chunk of process.stdin) raw += chunk;

let input;
try {
  input = JSON.parse(raw.replace(/^﻿/, ""));
} catch {
  process.exit(0);
}
const cmd = String(input?.tool_input?.command ?? "");
if (!BUILD.test(cmd) || SELF_CLEANING.test(cmd) || input?.tool_input?.run_in_background) {
  process.exit(0);
}

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const r = spawnSync(
  "powershell.exe",
  ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", join(root, "scripts", "deploy.ps1"), "-PostBuild"],
  { cwd: root, encoding: "utf8", windowsHide: true, timeout: 280_000 },
);
const out = `${r.stdout ?? ""}${r.stderr ?? ""}`.trim();
const freed = /Freed ([\d.,]+) MB/.exec(out)?.[1];
const summary = r.status !== 0
  ? `Post-build cleanup failed (exit ${r.status ?? r.error?.message}).`
  : /skipped/.test(out)
    ? "Post-build cleanup skipped: a build is still running."
    : `Post-build cleanup: freed ${freed ?? "0"} MB.`;

console.log(JSON.stringify({
  systemMessage: summary,
  hookSpecificOutput: {
    hookEventName: "PostToolUse",
    additionalContext: `scripts/deploy.ps1 -PostBuild ran after this build:\n${out}`,
  },
}));
