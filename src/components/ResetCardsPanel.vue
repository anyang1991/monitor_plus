<script setup lang="ts">
import type { ResetCardsView } from "../reset-cards";

defineProps<{ providers: { name: string; view: ResetCardsView }[] }>();
</script>

<template>
  <section class="reset-cards" aria-labelledby="reset-cards-title">
    <header class="reset-header">
      <h2 id="reset-cards-title">重置卡到期</h2>
      <span>账户可用卡 · 本地时间</span>
    </header>
    <div class="reset-grid">
      <article v-for="{ name, view } in providers" :key="name" class="reset-provider">
        <div class="reset-line">
          <h3>{{ name }}</h3>
          <span v-if="view.count">{{ view.count }} 张</span>
        </div>
        <template v-if="view.next">
          <div class="reset-line">
            <span class="reset-label" :title="view.next.label">最近 · {{ view.next.label }}</span>
            <strong>{{ view.next.countdown.text }}</strong>
          </div>
          <time :datetime="view.next.isoTime">{{ view.next.localTime }}</time>
        </template>
        <p v-else :class="{ 'reset-error': view.status === '读取失败' }">{{ view.status }}</p>
        <p v-if="view.typeSummary" class="reset-types">{{ view.typeSummary }}</p>
        <p v-if="view.next && view.undatedCount">{{ view.undatedCount }} 张到期时间未知</p>
        <p v-if="view.error" class="reset-error" :title="view.error">
          {{ view.status === "读取失败" ? view.error : `读取失败 · ${view.error}` }}
        </p>
      </article>
    </div>
  </section>
</template>

<style scoped>
.reset-cards {
  padding: 8px 12px;
  color: #a4aec3;
  font-size: 12px;
  line-height: 16px;
}
.reset-header,
.reset-line {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 4px;
}
.reset-header {
  flex-wrap: wrap;
  margin-bottom: 4px;
}
.reset-header h2,
.reset-line h3 {
  color: #e8ecf4;
  font-size: inherit;
  font-weight: 600;
}
.reset-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(126px, 100%), 1fr));
  gap: 8px;
}
.reset-provider {
  min-width: 0;
  padding: 8px;
  border: 1px solid #ffffff14;
  border-radius: 8px;
  background: #ffffff05;
}
.reset-provider h3 {
  margin-bottom: 4px;
}
.reset-label,
.reset-error {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.reset-types {
  margin-top: 4px;
  overflow-wrap: anywhere;
}
.reset-line strong,
.reset-provider time {
  font-variant-numeric: tabular-nums;
}
.reset-line strong {
  color: #b9b9ff;
  white-space: nowrap;
}
.reset-provider time {
  color: #d0d6e4;
}
.reset-error {
  color: #f56c6c;
}
</style>
