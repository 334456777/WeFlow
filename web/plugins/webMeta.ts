// 构建对自身的说明：编译进网页（`__WEFLOW_WEB__`），并写进 dist/weflow-web.json，供 `weflow web`
// 在安装或选用这个构建之前检查（#148）。测试里定义同样的值（test/setup.ts）。
import type { Plugin } from 'vite';
import pkg from '../package.json' with { type: 'json' };

export const WEB_META = {
  name: pkg.name,
  version: pkg.version,
  apiVersion: pkg.weflow.apiVersion,
  minBackendVersion: pkg.weflow.minBackendVersion,
};

export function webMeta(): Plugin {
  return {
    name: 'weflow-web-meta',
    generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'weflow-web.json', source: JSON.stringify(WEB_META, null, 2) + '\n' });
    },
  };
}
