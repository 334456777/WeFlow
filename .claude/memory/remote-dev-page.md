---
name: remote-dev-page
description: 用户经 Remote Control 远程看开发页时，默认只起 Vite 用示例数据，监听 0.0.0.0 的固定端口，给本机在 VPN 或局域网里的 IP；要合成账号得用户明确要求；收工时停掉
metadata:
  type: feedback
---

用户通过 Remote Control 驱动会话时，浏览器在用户自己的电脑或手机上，那边的 localhost 不是这台机器。用户要看开发页时，**默认用 WebUI 的示例数据**，只起 Vite、不起 serve：

`cd web && bun run dev --host 0.0.0.0 --port 5179 --strictPort`（后台运行）

- 让用户打开 `http://<本机在 VPN 或局域网里的 IP>:5179/ui/`（如 `tailscale ip -4`；地址写 IP 不写主机名、监听 0.0.0.0 时不连真实账号等通用规矩见 skill `weflow-web-check`）。先用内置浏览器 `find "示例数据"` 确认页面起来了，再告诉用户。
- 只有用户明确要合成账号（如「图片测试」会话、真实接口的行为、英文界面）时才加 `WEFLOW_DEV_ACCOUNT=dev`。
- 用户看远程页只为跟着看前端改动，背后接口缺失不用提醒。
- 不需要用户看时，用 skill `weflow-web-check` 自己查；用户要求关掉或收工时停掉 dev 服务器（杀整个进程树，见 [[windows-dev-environment]]）。

**Why:** 2026-10-15 用户的浏览器打不开本机 localhost；2026-10-19 用户说远程页只为看前端；2026-11-19 用户看到合成账号的旧数据，要求改用 WebUI 的示例数据，并把 `bun run dev` 改成只启动 Vite（#959）。
