import type { TiboSnapshot } from "./types";

export function describeAnnouncement(snapshot: TiboSnapshot | null, now: number) {
  const muted = "#a4aec3";
  if (!snapshot) return { value: "获取中", tip: "", color: muted, detail: "" };
  if (!snapshot.ok) {
    return { value: "读取失败", tip: snapshot.error ?? "", color: "#f56c6c", detail: "" };
  }

  const time = snapshot.effective_at_ms;
  const detail = snapshot.summary || snapshot.signal_summary || "";
  const timeLabel = time != null ? new Date(time).toLocaleString("zh-CN") : snapshot.next_date_full;
  const tip = [snapshot.preview_note, timeLabel, detail, snapshot.url,
    snapshot.stale ? "数据可能过期" : ""].filter(Boolean).join("\n");
  if (snapshot.preview_note) return { value: "预告", tip, color: "#e6a23c", detail };
  if (snapshot.stale) return { value: "数据可能过期", tip, color: "#e6a23c", detail };
  if (time == null) {
    if (snapshot.next_date_full || snapshot.announced_at || snapshot.summary) {
      return { value: "已官宣", tip, color: "#67c23a", detail: timeLabel || detail };
    }
    return { value: "无计划", tip: "", color: muted, detail: "" };
  }

  const remaining = time - now;
  const hours = Math.floor(remaining / 3_600_000);
  const minutes = Math.max(1, Math.ceil(remaining / 60_000));
  const color = hours < 24 ? "#f56c6c" : hours < 72 ? "#e6a23c" : "#67c23a";
  const value = remaining <= 0 ? "已到官宣时间" : hours >= 48
    ? "还有 " + Math.floor(hours / 24) + " 天"
    : hours >= 1 ? "还有 " + hours + " 小时" : "还有 " + minutes + " 分钟";
  return { value, tip, color, detail: timeLabel || detail };
}
