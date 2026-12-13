import { api } from "../lib/ipc";
import type { ContextLine, SubIssue } from "../lib/ipc";
import { esc } from "../lib/format";
import { icon } from "../lib/icons";
import { parseTimeCs } from "../lib/validate";
import { updateFileIssues } from "../lib/normalizeStore";
import { showToast } from "./Toast";

interface OpenOpts {
  inDir: string;
  file: string;
  /** 调整成功后回调（重校后的该文件提示），供结果区局部刷新。 */
  onSaved?: (file: string, issues: SubIssue[]) => void;
}

/** 厘秒 → "H:MM:SS.CS"（与后端 format_time_cs 一致）。 */
function formatCs(cs: number): string {
  const h = Math.floor(cs / 360000);
  const m = Math.floor(cs / 6000) % 60;
  const s = Math.floor(cs / 100) % 60;
  const c = cs % 100;
  const p = (n: number) => String(n).padStart(2, "0");
  return `${h}:${p(m)}:${p(s)}.${p(c)}`;
}

/** 偏移量输入 → 厘秒（非负）。接受「秒」如 1.25、.5，或「分:秒」如 1:02.5；非法返回 null。 */
export function parseShiftCs(raw: string): number | null {
  const m = /^(?:(\d{1,3}):)?(\d*)(?:\.(\d{1,2}))?$/.exec(raw.trim());
  if (!m || (!m[2] && !m[3])) return null;
  const min = Number(m[1] ?? 0);
  const sec = Number(m[2] || 0);
  const cs = Number((m[3] ?? "").padEnd(2, "0") || 0);
  if (m[1] !== undefined && sec >= 60) return null;
  return (min * 60 + sec) * 100 + cs;
}

/** 厘秒 → 输入框里的秒数文字（两位小数）。 */
const csToSeconds = (cs: number): string => `${Math.floor(cs / 100)}.${String(cs % 100).padStart(2, "0")}`;

/** 列表里显示的正文：去掉 {…} 样式标签，\N 换成「 / 」，\h 换成空格。 */
function displayText(text: string): string {
  return text.replace(/\{[^}]*\}/g, "").replace(/\\[Nn]/g, " / ").replace(/\\h/g, " ").trim();
}

/** 调整时间轴：列出原文全部对白，点一行即选中它及之后所有行，按头部的提前/延后量整体平移。 */
export async function openTimelineShifter(opts: OpenOpts): Promise<void> {
  const { inDir, file, onSaved } = opts;
  let lines: ContextLine[];
  try {
    lines = await api.readSubtitleDialogues(inDir, file);
  } catch (e) {
    showToast(String(e), "error");
    return;
  }
  const times = lines.map((l) => ({ s: parseTimeCs(l.start), e: parseTimeCs(l.end) }));

  const overlay = document.createElement("div");
  overlay.className = "modal-overlay";
  const dialog = document.createElement("div");
  dialog.className = "sub-editor ts-dialog glass";
  overlay.appendChild(dialog);

  const rowsHtml = lines.map((l, i) => {
    const shown = displayText(l.text);
    return `<tr data-i="${i}"${shown ? "" : ' class="ts-blank"'}>
      <td class="se-no">${l.lineNo}</td>
      <td class="ts-time ts-start"></td>
      <td class="ts-time ts-end"></td>
      <td class="ts-text" title="${esc(l.text)}">${shown ? esc(shown) : "（空白 / 特效行）"}</td>
    </tr>`;
  }).join("");

  dialog.innerHTML = `
    <div class="se-head">
      <span class="ts-title">${icon("timeShift", 16)}调整时间轴</span>
      <span class="se-file" title="${esc(file)}">${esc(file)}</span>
    </div>
    <div class="ts-bar">
      <div class="tabs ts-dir">
        <span class="tab" data-dir="-1">提前</span>
        <span class="tab active" data-dir="1">延后</span>
      </div>
      <input class="input ts-amount" value="0.00" spellcheck="false" autocomplete="off"
        title="秒，如 1.25；也可写 分:秒，如 1:02.50。↑↓ 调 0.01 秒，Shift+↑↓ 调 1 秒" />
      <span class="ts-unit">秒</span>
      <span class="ts-status"></span>
    </div>
    <div class="se-table-wrap">
      <table class="se-table ts-table">
        <colgroup><col class="se-c-no" /><col class="ts-c-time" /><col class="ts-c-time" /><col class="se-c-body" /></colgroup>
        <thead><tr><th>行号</th><th>开始</th><th>结束</th><th>正文</th></tr></thead>
        <tbody>${rowsHtml}</tbody>
      </table>
    </div>
    <div class="se-actions">
      <span class="ts-warn"></span>
      <button class="se-cancel">取消</button>
      <button class="btn-primary ts-ok" disabled>确认调整</button>
    </div>`;

  const $ = <T extends HTMLElement>(sel: string) => dialog.querySelector<T>(sel)!;
  const amount = $<HTMLInputElement>(".ts-amount");
  const okBtn = $<HTMLButtonElement>(".ts-ok");
  const status = $(".ts-status");
  const warn = $(".ts-warn");
  const rows = Array.from(dialog.querySelectorAll<HTMLTableRowElement>("tbody tr"));
  const cells = rows.map((tr) => ({
    start: tr.querySelector<HTMLElement>(".ts-start")!,
    end: tr.querySelector<HTMLElement>(".ts-end")!,
  }));

  let anchor: number | null = null; // 选中起点（lines 下标），其后全部选中
  let dir = 1;                      // 1 延后，-1 提前
  let busy = false;

  const deltaCs = (): number | null => {
    const v = parseShiftCs(amount.value);
    return v === null ? null : v * dir;
  };

  /** 一个时间格：未选中或无偏移显示原值；否则「原值 → 新值」，被截到 0 的新值标橙色。 */
  const timeCell = (raw: string, cs: number | null, d: number | null, on: boolean): { html: string; clamped: boolean } => {
    if (!on || !d || cs === null) return { html: esc(raw), clamped: false };
    const v = cs + d;
    const clamped = v < 0;
    return {
      html: `<span class="ts-old">${esc(raw)}</span><span class="ts-arrow">→</span><span class="ts-new${clamped ? " clamped" : ""}">${formatCs(Math.max(0, v))}</span>`,
      clamped,
    };
  };

  const refresh = () => {
    const d = deltaCs();
    amount.classList.toggle("bad", d === null);
    let clampedRows = 0;
    lines.forEach((l, i) => {
      const on = anchor !== null && i >= anchor;
      rows[i].classList.toggle("ts-sel", on);
      rows[i].classList.toggle("ts-anchor", i === anchor);
      const a = timeCell(l.start, times[i].s, d, on);
      const b = timeCell(l.end, times[i].e, d, on);
      cells[i].start.innerHTML = a.html;
      cells[i].end.innerHTML = b.html;
      if (a.clamped || b.clamped) clampedRows++;
    });
    status.textContent = anchor === null
      ? "点击任一行，选中它及之后的所有行"
      : `已选 ${lines.length - anchor} 条（第 ${anchor + 1} 条起，共 ${lines.length} 条）`;
    status.classList.toggle("on", anchor !== null);
    warn.textContent = clampedRows ? `${clampedRows} 条提前后不足 0，将截到 0:00:00.00` : "";
    okBtn.disabled = busy || anchor === null || !d;
  };

  const close = () => {
    overlay.remove();
    document.removeEventListener("keydown", onKey, true);
  };
  const onKey = (e: KeyboardEvent) => { if (e.key === "Escape" && !busy) close(); };
  document.addEventListener("keydown", onKey, true);
  overlay.addEventListener("mousedown", (e) => { if (e.target === overlay && !busy) close(); });
  $<HTMLButtonElement>(".se-cancel").onclick = () => { if (!busy) close(); };

  // 选行：点一行设为起点；再点起点取消
  $("tbody").addEventListener("click", (e) => {
    const tr = (e.target as HTMLElement).closest<HTMLElement>("tr");
    if (!tr) return;
    const i = Number(tr.dataset.i);
    anchor = anchor === i ? null : i;
    refresh();
  });

  // 方向切换
  const setDir = (d: number) => {
    dir = d;
    dialog.querySelectorAll<HTMLElement>(".ts-dir .tab").forEach((t) => t.classList.toggle("active", Number(t.dataset.dir) === d));
    refresh();
  };
  dialog.querySelectorAll<HTMLElement>(".ts-dir .tab").forEach((t) => { t.onclick = () => setDir(Number(t.dataset.dir)); });

  // 偏移量：输入 - / + 开头直接切方向；↑↓ 微调；回车确认
  amount.addEventListener("input", () => {
    const m = /^\s*([+-])/.exec(amount.value);
    if (m) {
      amount.value = amount.value.replace(/^\s*[+-]\s*/, "");
      setDir(m[1] === "-" ? -1 : 1);
      return;
    }
    refresh();
  });
  amount.addEventListener("focus", () => amount.select());
  amount.addEventListener("keydown", (e) => {
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      const step = e.shiftKey ? 100 : 1;
      const cur = parseShiftCs(amount.value) ?? 0;
      amount.value = csToSeconds(Math.max(0, cur + (e.key === "ArrowUp" ? step : -step)));
      refresh();
    } else if (e.key === "Enter" && !okBtn.disabled) {
      okBtn.click();
    }
  });

  okBtn.onclick = async () => {
    const d = deltaCs();
    if (anchor === null || !d || busy) return;
    busy = true;
    okBtn.textContent = "调整中…";
    refresh();
    try {
      const r = await api.shiftSubtitleTimeline(inDir, file, lines[anchor].lineNo, d);
      updateFileIssues(file, r.issues);
      close();
      onSaved?.(file, r.issues);
      const what = `${d < 0 ? "提前" : "延后"} ${csToSeconds(Math.abs(d))} 秒`;
      showToast(`已将 ${r.shifted} 条字幕${what}${r.clamped ? `（${r.clamped} 条截到 0）` : ""}，该文件剩余 ${r.issues.length} 条提示`);
    } catch (e) {
      busy = false;
      okBtn.textContent = "确认调整";
      refresh();
      showToast("调整失败：" + String(e), "error");
    }
  };

  document.body.appendChild(overlay);
  refresh();
  amount.focus();
}
