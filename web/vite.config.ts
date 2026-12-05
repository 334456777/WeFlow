import react from '@vitejs/plugin-react';
import { defineConfig, loadEnv, type ProxyOptions } from 'vite';
import { iconNames } from './plugins/iconNames.ts';
import { iconWeights } from './plugins/iconWeights.ts';
import { jsxFactory } from './plugins/jsxFactory.ts';
import { plainImport } from './plugins/plainImport.ts';
import { viteReactAlias } from './plugins/reactAlias.ts';
import { BUDGET, sizeBudget } from './plugins/sizeBudget.ts';
import { WEB_META, webMeta } from './plugins/webMeta.ts';

export default defineConfig(({ mode }) => {
  // WEFLOW_* 来自 shell 或 web/.env.local；`weflow serve` 读的是同一个 WEFLOW_HTTP_TOKEN
  const env = loadEnv(mode, process.cwd(), 'WEFLOW_');
  const target = env.WEFLOW_SERVE_URL;
  const token = env.WEFLOW_HTTP_TOKEN;

  // /ui/ 以外的路径都属于 `weflow serve`：命令路由（/chat/sessions）、/api/、/jobs、/health、/openapi.json。
  // `/` 本身留给 Vite，由它转到 /ui/。没有设 WEFLOW_SERVE_URL 时什么都不代理，也不转给 `weflow serve` 的默认端口
  // （那里可能是读着某个账号的服务端）：没有服务端应答网页，网页于是显示示例数据（src/mock，#879）。
  const api: ProxyOptions = {
    target,
    changeOrigin: true,
    configure(proxy) {
      // 令牌只留在开发者的机器上：在这里加到请求上，不编译进网页
      if (!token) return;
      proxy.on('proxyReq', req => {
        if (!req.getHeader('authorization')) req.setHeader('authorization', 'Bearer ' + token);
      });
    },
  };
  const proxy = target ? { '^/(?!ui(/|$)|$)': api } : undefined;

  return {
    // weflow serve 在 /ui/ 下托管网页（#146）
    base: '/ui/',
    define: { __WEFLOW_WEB__: JSON.stringify(WEB_META) },
    resolve: { alias: viteReactAlias() },
    optimizeDeps: { exclude: ['react', 'react-dom'] },
    // 经典运行时加上 jsxFactory，网页的 JSX 交给 Preact 的 createElement；别名覆盖对 `react`、`react-dom` 的导入，
    // 包括调用 React 的 createElement 的图标包
    plugins: [react({ jsxRuntime: 'classic' }), jsxFactory(), iconWeights(), iconNames(), plainImport(), webMeta(), sizeBudget()],
    build: {
      // Vite 自己的警告与体积上限取同一个大小（#159）
      chunkSizeWarningLimit: BUDGET.js / 1000,
      // 网页是一个 chunk，用 import() 加载的 chunk（英文翻译、示例服务端、皮肤的样式表）不导入别的 chunk，所以从不写出
      // `<link rel="modulepreload">`：在浏览器不支持时代为获取这些链接的 polyfill 只会白占体积（#783）
      modulePreload: { polyfill: false },
    },
    server: { proxy },
    preview: { proxy },
  };
});
