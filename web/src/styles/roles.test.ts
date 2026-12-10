// 皮肤给出的令牌（#828，styles/tokens.css）：页面只读角色令牌，不读皮肤的原始令牌；读取的每个变量都在某处给出，
// 拼错的角色名因此在这里报出，而不是画成一个缺了它的表面。默认以外的皮肤（#830，styles/skins/<id>.css）
// 只设置默认皮肤和其他样式表已经给出的令牌，以及自己的原始令牌 `--<id>-…`：只有它给出的令牌，在其他皮肤下都没有定义。
import { describe, expect, test } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';

const src = join(import.meta.dir, '..');
/** 默认皮肤的样式表，以及它的原始令牌的前缀。 */
const DEFAULT = { sheet: 'styles/neumorphism.css', raw: '--neu-' };
/** 默认以外的皮肤的样式表所在的目录，每个皮肤一个样式表，以皮肤的 id 命名（skin.ts）。 */
const SKINS = 'styles/skins/';
/** 给用颜色表达选中的皮肤留的令牌；新拟态不用它们。 */
const RESERVED = ['--accent', '--on-accent'];

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory()
    ? files(join(dir, entry.name))
    : /\.(css|tsx?)$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)
      ? [relative(src, join(dir, entry.name)).replaceAll('\\', '/')] : []);
}

/**
 * 去掉注释后的文字：样式表只有块注释；脚本的注释和字符串按源码的顺序一次匹配，谁先出现先算谁，
 * `//` 注释里的引号不开始字符串，字符串里的 `//` 也不开始注释（与 plugins/iconWeights.ts 的 `codeOnly` 相同，#1354）。
 */
const code = (path: string, text: string) => path.endsWith('.css')
  ? text.replace(/\/\*[\s\S]*?\*\//g, '')
  : text.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*|'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\\n])*"|`(?:\\[\s\S]|[^`\\])*`/g,
    found => (found.startsWith('/') ? '' : found));
const all = files(src);
/** 每个样式表和脚本去掉注释后的文字，以路径为键：注释里写到的 `var(--x)` 和带引号的 `--x` 不算读取和设置。 */
const texts = new Map(all.map(path => [path, code(path, readFileSync(join(src, path), 'utf8'))]));
const sheets = all.filter(path => path.endsWith('.css'));
const scripts = all.filter(path => !path.endsWith('.css'));
const names = (text: string, pattern: RegExp) => new Set([...text.matchAll(pattern)].map(match => match[1]));
/** 一段文字用 var() 读取的变量。 */
const reads = (text: string) => names(text, /var\((--[\w-]+)/g);
/** 一个样式表设置的变量。 */
const declared = (css: string) => names(css, /(--[\w-]+)\s*:/g);
/** 一个脚本写出名字的变量（写在引号或反引号里）：element.style.setProperty('--x', …)、getPropertyValue('--x') 之类。 */
const named = (script: string) => names(script, /['"`](--[\w-]+)['"`]/g);

/** `paths` 中的皮肤，默认皮肤在最前：每个皮肤的样式表和它的原始令牌的前缀 `--<id>-`。皮肤的样式表直接放在
 * styles/skins/ 下；以皮肤的 id 命名的目录里是它的图片、字体和脚本（skin.ts 的 `runtime`），不是样式表。 */
const skinsIn = (paths: string[]) => [DEFAULT, ...paths.filter(path => path.startsWith(SKINS) && /^[^/]+\.css$/.test(path.slice(SKINS.length)))
  .map(sheet => ({ sheet, raw: `--${sheet.slice(SKINS.length, -'.css'.length)}-` }))];

/** `texts` 中在皮肤自己的样式表之外读取或设置它的原始令牌的地方，每条写成 `<path>: <prefix>…`。 */
function rawAstray(texts: Map<string, string>): string[] {
  return skinsIn([...texts.keys()]).flatMap(({ sheet, raw }) => {
    const prefix = raw.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const token = new RegExp(`(?<![\\w-])${prefix}[\\w-]`);
    return [...texts].filter(([path, text]) => path !== sheet && token.test(text)).map(([path]) => `${path}: ${raw}…`);
  });
}

/** 默认以外的皮肤在 `texts` 中设置的变量里，既不是其他样式表或脚本给出的（默认皮肤的令牌和角色、共用的令牌、
 * 角色和页面的变量），也不是它自己的原始令牌的那些。 */
function strayTokens(texts: Map<string, string>): string[] {
  const skins = skinsIn([...texts.keys()]).slice(1);
  const own = new Set(skins.map(skin => skin.sheet));
  const given = new Set([...texts].filter(([path]) => !own.has(path))
    .flatMap(([path, text]) => [...(path.endsWith('.css') ? declared(text) : named(text))]));
  return skins.flatMap(({ sheet, raw }) => [...declared(texts.get(sheet)!)]
    .filter(name => !given.has(name) && !name.startsWith(raw)).map(name => `${sheet}: ${name}`));
}

describe('the skin’s tokens', () => {
  test('a comment reads and sets nothing, a string with // in it still does', () => {
    const script = "// 读 var(--a)，设 '--b'\n/* var(--c) */ el.style.setProperty('--d', 'url(//x)'); // '--e'\nconst f = `var(--f) // ${g}`;";
    expect([...reads(code('a.ts', script))]).toEqual(['--f']);
    expect([...named(code('a.ts', script))]).toEqual(['--d']);
    expect([...declared(code('a.css', '/* --a: 1; */ .x { --b: url(//y); }'))]).toEqual(['--b']);
  });

  test('only a skin reads or sets its raw tokens', () => {
    expect(rawAstray(texts)).toEqual([]);
  });

  test('a skin other than the default sets the tokens given elsewhere and raw tokens of its own only (#784)', () => {
    expect(strayTokens(texts)).toEqual([]);
  });

  test('the rules of raw tokens hold for a skin added', () => {
    const added = new Map([
      [DEFAULT.sheet, '@layer tokens { :root { --neu-surface: #eee; --button-bg: var(--neu-surface); --fade-bg: var(--neu-surface); } }'],
      ['app.css', '@layer app { .a { background: var(--button-bg); } .b { background: var(--paper-grain); } }'],
      ['motion.ts', "element.style.setProperty('--turn', '1');"],
      ['styles/skins/paper.css', "@layer skin { :root[data-skin='paper'] { --paper-grain: url(a.png); --button-bg: var(--paper-grain);"
        + ' --turn: 2; --grain: 1; --fade-bg: var(--neu-surface); } }'],
    ]);
    // 页面读了 paper 的原始令牌，paper 读了默认皮肤的；paper 还给出了其他皮肤都没有的令牌
    expect(rawAstray(added)).toEqual(['styles/skins/paper.css: --neu-…', 'app.css: --paper-…']);
    expect(strayTokens(added)).toEqual(['styles/skins/paper.css: --grain']);
  });

  test('every variable read is given by a style sheet or set by a script', () => {
    const given = new Set(sheets.flatMap(path => [...declared(texts.get(path)!)]));
    for (const path of scripts) for (const name of named(texts.get(path)!)) given.add(name);
    const missing = all.flatMap(path => [...reads(texts.get(path)!)].filter(name => !given.has(name)).map(name => `${path}: ${name}`));
    expect(missing).toEqual([]);
  });

  test('every role the default skin gives is read somewhere else', () => {
    const roles = [...declared(texts.get(DEFAULT.sheet)!)].filter(name => !name.startsWith(DEFAULT.raw) && !RESERVED.includes(name));
    // 用 var() 读取，或者由脚本读取
    const elsewhere = new Set(all.filter(path => path !== DEFAULT.sheet).flatMap(path => [...reads(texts.get(path)!)]));
    for (const path of scripts) for (const name of named(texts.get(path)!)) elsewhere.add(name);
    expect(roles.filter(name => !elsewhere.has(name))).toEqual([]);
  });
});
