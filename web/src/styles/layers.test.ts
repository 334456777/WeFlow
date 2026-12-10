// 样式表的层叠层（#827）：tokens.css 在任何规则之前按顺序声明各层，main.tsx 最先加载它，
// 每个样式表的全部规则都在所属的层里，因为不在任何层里的规则会胜过所有的层。
import { describe, expect, test } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';

const src = join(import.meta.dir, '..');
// 最前面的 components 层是液态玻璃皮肤所用组件库的（#1733，见 tokens.css）
const ORDER = '@layer components, tokens, app, pages, roles, skin;';
/** 默认以外的皮肤的样式表所在的目录，每个皮肤一个样式表，以皮肤的 id 命名（skin.ts）。 */
const SKINS = 'styles/skins/';

const read = (path: string) => readFileSync(join(src, path), 'utf8');
const withoutComments = (css: string) => css.replace(/\/\*[\s\S]*?\*\//g, '').trim();

function sheets(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory()
    ? sheets(join(dir, entry.name))
    : entry.name.endsWith('.css') ? [relative(src, join(dir, entry.name)).replaceAll('\\', '/')] : []);
}

/** `css` 是否只有一个 `@layer <name> { … }` 块，没有别的。 */
function inLayer(css: string, name: string): boolean {
  const head = `@layer ${name} {`;
  if (!css.startsWith(head) || !css.endsWith('}')) return false;
  let depth = 0;
  for (let i = head.length - 1; i < css.length; i++) {
    if (css[i] === '{') depth += 1;
    else if (css[i] === '}' && --depth === 0) return i === css.length - 1;
  }
  return false;
}

/** `css` 中样式规则的选择器，不论嵌套在哪里（层、媒体查询）；不含关键帧。 */
function selectors(css: string): string[] {
  const found: string[] = [];
  let depth = 0;
  let keyframes = -1;
  let start = 0;
  for (let i = 0; i < css.length; i++) {
    if (css[i] === '{') {
      const prelude = css.slice(start, i).trim();
      if (prelude.startsWith('@keyframes') && keyframes < 0) keyframes = depth;
      // 选择器之间的逗号，不是 :is() 等里面的逗号
      else if (!prelude.startsWith('@') && keyframes < 0) found.push(...prelude.split(/,(?![^(]*\))/).map(selector => selector.trim()));
      depth += 1;
      start = i + 1;
    } else if (css[i] === '}') {
      depth -= 1;
      if (depth === keyframes) keyframes = -1;
      start = i + 1;
    } else if (css[i] === ';') {
      start = i + 1;
    }
  }
  return found;
}

describe('cascade layers', () => {
  test('tokens.css names the layers first', () => {
    const css = withoutComments(read('styles/tokens.css'));
    expect(css.startsWith(ORDER)).toBe(true);
    expect(inLayer(css.slice(ORDER.length).trim(), 'tokens')).toBe(true);
  });

  test('main.tsx loads tokens.css before any other module', () => {
    const imports = [...read('main.tsx').matchAll(/^import .*?'([^']+)';$/gm)].map(match => match[1]);
    expect(imports[0]).toBe('./styles/tokens.css');
  });

  test('main.tsx loads the default skin next, then app.css and the roles', () => {
    const imports = [...read('main.tsx').matchAll(/^import .*?'([^']+)';$/gm)].map(match => match[1]);
    expect(imports.slice(1, 4)).toEqual(['./styles/neumorphism.css', './app.css', './styles/roles.css']);
  });

  test('every rule is in its sheet’s layer', () => {
    // 默认皮肤的令牌是每个皮肤的基础，所以也在 tokens 层
    const layer = (path: string) => path === 'styles/neumorphism.css' ? 'tokens'
      : path === 'styles/roles.css' ? 'roles' : path.startsWith(SKINS) ? 'skin' : path === 'app.css' ? 'app' : 'pages';
    const outside = sheets(src).filter(path => path !== 'styles/tokens.css')
      .filter(path => !inLayer(withoutComments(read(path)), layer(path)));
    expect(outside).toEqual([]);
  });

  test('the selectors of a sheet are read wherever they are nested', () => {
    const own = ":root[data-skin='a']";
    expect(selectors(`@layer skin { ${own} { --x: 1; } ${own} .b, ${own} :is(.c, .d) { color: red; }`
      + ` @media (width < 9px) { ${own} p { margin: 0; } } @keyframes k { from { opacity: 0; } 50% { opacity: 1; } } }`))
      .toEqual([own, `${own} .b`, `${own} :is(.c, .d)`, `${own} p`]);
  });

  test('a skin’s rules hold only while it is on (#830)', () => {
    const astray = sheets(src).filter(path => path.startsWith(SKINS)).flatMap(path => {
      const own = `:root[data-skin='${path.slice(SKINS.length, -'.css'.length)}']`;
      return selectors(withoutComments(read(path))).filter(selector => !selector.startsWith(own)).map(selector => `${path}: ${selector}`);
    });
    expect(astray).toEqual([]);
  });
});
