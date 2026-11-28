// Phosphor 给每个图标组件起了供 React DevTools 显示的名字（`GearIcon`），在首屏 gzip 后约占 1 kB（#783）。
// 网页上没有代码读这些名字，所以生产构建去掉它们。
import type { Plugin } from 'vite';

/** 去掉给 `displayName` 赋值的语句后的 `code`（Phosphor 的一个组件模块）。 */
export function dropDisplayNames(code: string): string {
  return code.replace(/^\w+\.displayName = "\w+";\r?\n/gm, '');
}

export function iconNames(): Plugin {
  return {
    name: 'weflow-icon-names',
    apply: 'build',
    transform(code, id) {
      if (!/@phosphor-icons[\\/]react[\\/]dist[\\/](?:csr|lib)[\\/]\w+\.es\.js$/.test(id)) return null;
      const trimmed = dropDisplayNames(code);
      return trimmed === code ? null : { code: trimmed, map: null };
    },
  };
}
