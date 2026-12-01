import type { ResetCardsSnapshot } from "./types";

const localDateTime = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hourCycle: "h23",
});

function expiryCountdown(ms: number) {
  const totalSeconds = Math.ceil(ms / 1000);
  const totalMinutes = Math.floor(totalSeconds / 60);
  const totalHours = Math.floor(totalMinutes / 60);
  const days = Math.floor(totalHours / 24);
  const hours = totalHours % 24;
  const minutes = totalMinutes % 60;
  const seconds = totalSeconds % 60;

  if (days) return { text: `${days}天${hours}时`, compact: days > 99 ? "99+天" : `${days}天` };
  if (hours) return { text: `${hours}时${minutes}分`, compact: `${hours}时` };
  if (minutes) return { text: `${minutes}分${seconds}秒`, compact: `${minutes}分` };
  return { text: `${seconds}秒`, compact: "<1分" };
}

// null 是尚未收到快照，undefined 是旧快照没有 cards 字段。
export function describeResetCards(snapshot: ResetCardsSnapshot | null | undefined,
  now: number,
  signedOut = false,
) {
  const types = new Map<string, number>();
  let count = 0;
  let undatedCount = 0;
  let earliest: { label: string; expiresAt: number } | null = null;

  for (const card of snapshot?.cards ?? []) {
    const expiresAt = card.expires_at_ms;
    if (expiresAt != null && expiresAt <= now) continue;

    const label = card.label.trim() || "账户卡";
    types.set(label, (types.get(label) ?? 0) + 1);
    count++;

    if (expiresAt == null) undatedCount++;
    else if (!earliest || expiresAt < earliest.expiresAt) earliest = { label, expiresAt };
  }

  const next = earliest && {
    label: earliest.label,
    localTime: localDateTime.format(earliest.expiresAt),
    isoTime: new Date(earliest.expiresAt).toISOString(),
    countdown: expiryCountdown(earliest.expiresAt - now),
  };
  const error = snapshot?.error ?? null;
  let status = "无可用卡";
  if (signedOut) status = "未登录";
  else if (snapshot === null) status = "读取中";
  else if (!snapshot) status = "暂未提供";
  else if (count) status = "到期未知";
  else if (error) status = "读取失败";

  const typeSummary = Array.from(types, ([label, quantity]) => `${label} ×${quantity}`).join(" · ");
  const expirySummary = next
    ? `最近到期 · ${next.label} · ${next.localTime}（本地时间）`
    : status;
  const tooltip = [
    expirySummary,
    count ? `${count} 张 · ${typeSummary}` : "",
    next && undatedCount ? `${undatedCount} 张到期时间未知` : "",
    error,
  ].filter(Boolean).join("\n");

  return { count, undatedCount, typeSummary, next, error, status, tooltip };
}

export type ResetCardsView = ReturnType<typeof describeResetCards>;
