<script setup lang="ts">
import { shallowRef } from 'vue'
import { withBase } from 'vitepress'

const spans = [
  { name: 'Checkout', start: 0, duration: 900, color: '#70e4b6',
    note: 'The request took 900 ms. Its child spans cover 640 ms, leaving 260 ms unexplained.' },
  { name: 'Database', start: 100, duration: 640, color: '#a3bcff',
    note: 'The database call covers 71% of the request. That includes time spent in the client and network.' },
  { name: 'Cache', start: 120, duration: 100, color: '#ffbb72',
    note: 'All 100 ms of cache activity overlap the database call. Adding both durations would double-count that time.' },
]
const selected = shallowRef(spans[1])
const guides = [
  { path: 'architecture', title: 'Architecture', description: 'Follow data from the .NET worker through the Rust daemon to the desktop and local agents.' },
  { path: 'diagnostics', title: 'Diagnostics', description: 'See how Overclock connects Aspire spans to managed stacks, GC pauses and thread pool activity.' },
  { path: 'mcp', title: 'MCP contract', description: 'Explore the tools agents can call, the evidence they receive and the permissions needed to record.' },
]
</script>

<template>
  <main class="landing">
    <section class="intro">
      <div>
        <p class="label">Architecture proposal</p>
        <h1>Local profiling for<br><span>.NET and Aspire</span></h1>
        <p class="lede">How Overclock will help developers and local agents trace slow requests and inspect running .NET processes.</p>
        <a class="start" :href="withBase('/architecture.html')">Read the architecture <span aria-hidden="true">→</span></a>
      </div>
      <figure>
        <figcaption><span>POST /checkout</span> Example trace</figcaption>
        <div class="scale" aria-hidden="true">
          <span>0</span><span>300</span><span>600</span><span>900 ms</span>
        </div>
        <button v-for="span in spans" :key="span.name" :aria-pressed="selected === span"
          :style="{ '--bar': span.color }" @click="selected = span">
          {{ span.name }}
          <span class="track">
            <span :style="{ left: span.start / spans[0].duration * 100 + '%', width: span.duration / spans[0].duration * 100 + '%' }"></span>
          </span>
          <span class="time">{{ span.duration }} ms</span>
        </button>
        <p class="note" aria-live="polite">{{ selected.note }}</p>
      </figure>
    </section>
    <nav aria-label="Design guides">
      <a v-for="(guide, index) in guides" :key="guide.path" :href="withBase('/' + guide.path + '.html')">
        <span class="label" aria-hidden="true">0{{ index + 1 }}</span>
        <h2>{{ guide.title }} <span aria-hidden="true">↗</span></h2>
        <p>{{ guide.description }}</p>
      </a>
    </nav>
  </main>
</template>

<style scoped>
.landing {
  width: min(1120px, 90%);
  margin: auto;
  padding-block: clamp(48px, 8vw, 112px);
}

.intro {
  display: grid;
  grid-template-columns: 1fr 1.08fr;
  align-items: center;
  gap: 6%;
}

.label {
  font: 600 12px var(--vp-font-family-mono);
  letter-spacing: .11em;
  color: var(--vp-c-brand-1);
  text-transform: uppercase;
}

h1 {
  font-size: clamp(40px, 4.5vw, 62px);
  letter-spacing: -.055em;
  font-weight: 720;
  line-height: 1.07;
  margin: 20px 0;
}

h1 span, h2 span { color: var(--vp-c-brand-1); }

.lede {
  color: var(--vp-c-text-2);
  max-width: 42ch;
  font-size: 18px;
  line-height: 1.6;
}

.start {
  display: inline-flex;
  align-items: center;
  gap: 14px;
  margin-top: 28px;
  padding: 11px 20px;
  border-radius: 9px;
  background: var(--vp-c-brand-3);
  color: white;
  font-size: 15px;
  font-weight: 600;
}

.start:hover { background: #075d49; }

figure {
  --name: 88px;
  --time: 68px;
  color: #e9f8f4;
  background: #102023;
  border: 1px solid #305052;
  border-radius: 18px;
  padding: 26px;
  box-shadow: 0 18px 45px -22px #043e3860;
  font: 13px var(--vp-font-family-mono);
}

figcaption {
  display: flex;
  align-items: center;
  justify-content: space-between;
  color: #a9bfbd;
  font-size: 12px;
}

figcaption span { color: #70e4b6; font-size: 15px; }

.scale {
  display: grid;
  grid-template-columns: repeat(3, 1fr) 0;
  margin: 32px var(--time) 8px var(--name);
  color: #a9bfbd;
  font-size: 11px;
}

.scale span { width: max-content; transform: translateX(-50%); }

button {
  display: grid;
  grid-template-columns: var(--name) 1fr var(--time);
  align-items: center;
  width: 100%;
  text-align: left;
  border-radius: 6px;
  color: #d6e2e1;
}

button:hover, button[aria-pressed=true] {
  color: var(--bar);
  background: #ffffff0a;
  box-shadow: 0 0 0 6px #ffffff0a;
}

button:focus-visible { outline: 2px solid white; }
.time { text-align: right; }

.track {
  position: relative;
  height: 44px;
  background: linear-gradient(90deg, #355155 1px, transparent 1px) 0 0 / calc(100% / 3) 100%;
  box-shadow: 1px 0 #355155;
}

.track span {
  position: absolute;
  top: 14px;
  height: 16px;
  border-radius: 4px;
  background: var(--bar);
}

.note {
  font: 14px/1.55 var(--vp-font-family-base);
  color: #c7dcda;
  border-top: 1px solid #345053;
  padding-top: 18px;
  margin-top: 18px;
  min-height: calc(3lh + 19px);
}

nav {
  margin-top: clamp(50px, 7vw, 96px);
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 4%;
}

nav a { padding-top: 24px; border-top: 1px solid var(--vp-c-divider); }
nav a:hover { border-color: var(--vp-c-brand-1); }
nav a:hover h2 { color: var(--vp-c-brand-1); }
h2 { margin: 12px 0; font-size: 22px; font-weight: 650; letter-spacing: -.03em; }
h2 span { float: right; }
nav p { color: var(--vp-c-text-2); font-size: 15px; line-height: 1.65; }

@media (max-width: 860px) {
  .landing { max-width: 570px; }
  .intro, nav { grid-template-columns: 1fr; gap: 32px; }
  .lede { font-size: 16px; }
  figure { --name: 72px; --time: 55px; padding: 18px; font-size: 12px; }
  figcaption span { font-size: 13px; }
  .scale { font-size: 10px; }
  .note { min-height: calc(4lh + 19px); }
}
</style>
