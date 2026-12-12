---
name: weflow-design-system-artifact
description: WebUI 设计系统的 artifact 地址与建法；不写 namespace、主题名带 Dark/Night、预览自己画表面；它是快照，不随代码更新
metadata:
  type: reference
---

2026-11-19 从 `web/`（提交 f041e070）提取了 WebUI 的设计系统，做成 Design System 类型的 artifact：https://claude.ai/artifact/XD1CaYzWcxznXUU4XkY7pt （任何人凭链接可看，Wiki「WebUI 实现」#设计语言 链接它）。

- 四个主题 = 皮肤 × 深浅：light、dark（新拟态），sticker、sticker-night（贴纸）；名字带 Light/Dark/Day/Night。
- 组件只有 CSS（`components/bundle.css` 由 app.css、roles.css、chat.css 和贴纸皮肤改写而成），没有 bundle.js；预览是静态 HTML，用仓库里真实的类名。
- 它是快照，不随代码更新；改了网页的样式要重新同步。

**Why:** 这种类型的页面有两个不明显的行为，第一次就踩到：索引里写了 `namespace` 却没有 bundle.js 时，页面把预览当静态图、禁用主题切换；页面按主题**名字**里有没有 `dark|night` 决定铺深色底，并把预览的 html、body 背景强制设为透明。

**How to apply:** 再改这个设计系统时，索引不写 namespace；主题名保留英文的 Dark/Night；每个预览用 `html body { min-height: 100vh; background: … !important }` 自己画表面。改之前先读索引（页面会自己保存并重排键）。线上页面要登录 claude.ai 才能看；本地可以编译 tokens.css 后用 `web/smoke/cdp.ts` 无头渲染检查。相关：skill `weflow-web-check`。
