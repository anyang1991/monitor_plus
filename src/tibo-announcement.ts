import type { AnnouncementKind, TiboSnapshot } from "./types";

const muted = "#a4aec3";
const pending = "#e6a23c";
const confirmed = "#67c23a";
const localTime = new Intl.DateTimeFormat("zh-CN", {
  month: "numeric",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hourCycle: "h23",
  timeZoneName: "shortOffset",
});

const resultName = (kind?: AnnouncementKind | null) => kind === "banked_card" ? "发卡" : "重置";

export function describeAnnouncement(snapshot: TiboSnapshot | null, now: number) {
  const post = snapshot?.summary ?? "";
  const label = snapshot?.event_kind === "banked_card" ? "X 官宣发卡" : "X 官宣重置";
  const previous = snapshot?.last_observed
    ? `站方上次观测到${resultName(snapshot.last_observed.kind)} · ${localTime.format(snapshot.last_observed.at_ms)}`
    : "";
  const time = snapshot?.effective_at_ms ?? snapshot?.deadline_at_ms;
  const timeLabel = time != null
    ? `${snapshot?.effective_at_ms != null ? "生效时间" : "官宣窗口截止"} ${localTime.format(time)}`
    : snapshot?.next_date_full ?? "";
  const view = (value: string, color: string, detail = "", result = "") => ({
    label, value, color, detail, previous,
    tip: [result, snapshot?.preview_note, timeLabel, post, previous, snapshot?.url,
      snapshot?.stale ? "官宣源数据可能过期" : ""].filter(Boolean).join("\n"),
  });
  if (!snapshot) return view("获取中", muted);
  if (!snapshot.ok) return view("读取失败", "#f56c6c", "", snapshot.error ?? "");

  const card = snapshot.event_kind === "banked_card";
  if (snapshot.confirmation) {
    const account = snapshot.confirmation === "account";
    const value = account
      ? (card ? "本账户已到账" : "本账户额度已重置")
      : (card ? "站方已观测发卡" : "站方已观测重置");
    const result = account
      ? (card ? "本机 Codex 账户读到新卡" : "本机 Codex 账户的额度窗口提前刷新")
      : "codex-reset.com 的公开观测";
    const detail = snapshot.confirmed_at_ms != null
      ? `${result} · ${localTime.format(snapshot.confirmed_at_ms)}`
      : result;
    return view(value, confirmed, detail, detail);
  }
  if (snapshot.stale) return view("数据可能过期", pending, post);
  if (snapshot.preview_note) return view("预告", pending, post);
  const detail = [timeLabel, post].filter(Boolean).join(" · ");
  if (snapshot.window_expired || (snapshot.deadline_at_ms != null && snapshot.deadline_at_ms <= now)) {
    return view("窗口已过，待确认", pending, detail);
  }
  if (time == null) {
    if (snapshot.event_kind || snapshot.next_date_full || snapshot.announced_at || post) {
      return view("待确认", pending, detail);
    }
    return view("无计划", muted);
  }

  const remaining = time - now;
  const hours = Math.floor(remaining / 3_600_000);
  const minutes = Math.max(1, Math.ceil(remaining / 60_000));
  if (remaining <= 0) return view("到时待确认", pending, detail);
  const duration = hours >= 48 ? `${Math.floor(hours / 24)} 天`
    : hours >= 1 ? `${hours} 小时` : `${minutes} 分钟`;
  return view(`${snapshot.effective_at_ms != null ? "还有" : "距截止"} ${duration}`, pending, detail);
}
