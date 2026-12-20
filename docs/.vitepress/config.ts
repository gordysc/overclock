import { readFileSync } from 'node:fs'
import { renderMermaidSVG } from 'beautiful-mermaid'
import { defineConfig } from 'vitepress'

const icon = readFileSync(new URL('../../assets/icon.svg', import.meta.url))
const logo = 'data:image/svg+xml;base64,' + icon.toString('base64')
const guides = [
  { text: 'Architecture', link: '/architecture' },
  { text: 'Diagnostics', link: '/diagnostics' },
  { text: 'MCP contract', link: '/mcp' },
]

export default defineConfig({
  title: 'Overclock',
  description: 'Architecture of a local profiler for .NET and Aspire, with a desktop workbench and MCP tools.',
  base: '/overclock/',
  // Only explicitly included guides go into the site and its local search index.
  srcDir: 'site',
  head: [['link', { rel: 'icon', href: logo }]],
  themeConfig: {
    logo: { src: logo, alt: '' },
    nav: guides,
    sidebar: [{ text: 'Design guides', items: guides }],
    search: { provider: 'local' },
    socialLinks: [{ icon: 'github', link: 'https://github.com/gordysc/overclock' }],
    outline: [2, 3],
  },
  markdown: {
    config(md) {
      // Render the GitHub Mermaid fence at build time, without a browser runtime.
      const fence = md.renderer.rules.fence!
      md.renderer.rules.fence = (tokens, index, options, env, self) => {
        const token = tokens[index]
        if (token.info.trim() !== 'mermaid') return fence(tokens, index, options, env, self)

        const svg = renderMermaidSVG(token.content, {
          bg: '#102023', fg: '#f0faf7', accent: '#68e1b6', border: '#50716c',
          surface: '#193135', muted: '#b7d2cf', padding: 14, nodeSpacing: 15,
        })
          .replace(/@import url\(.*?\);/, '') // Keep the diagram self-contained.
          // The renderer already mirrors the start marker. A second flip hides it under the node.
          .replace('orient="auto-start-reverse"', 'orient="auto"')
        const image = 'data:image/svg+xml;base64,' + Buffer.from(svg).toString('base64')
        return `<div class="process-map" tabindex="0" role="region" aria-label="Scrollable process map">
          <img src="${image}" alt="Desktop, CLI and MCP clients share a Rust daemon. It reads Aspire spans and EventPipe data from a .NET worker, buffers live data and stores captures in SQLite and profile blocks.">
        </div>`
      }
    },
  },
})
