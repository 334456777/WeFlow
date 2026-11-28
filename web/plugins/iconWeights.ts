// Phosphor 的每个图标都带有六种粗细的路径，网页只画其中三种（#159）：这个插件从每个图标的定义
// `new Map([["bold", …], ["duotone", …], …])` 里保留这三种，去掉其余几种。
// 生产构建再进一步，每个图标只保留它实际画出的粗细。
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Plugin } from 'vite';

/** 网页画的粗细；`iconWeights.test.ts` 检查网页没有用到其他粗细。 */
export const ICON_WEIGHTS = ['regular', 'fill', 'bold'];

/** 从 `i` 开始的字符串或块注释之后的位置，其中的内容一并跳过；`i` 处是其他字符时为 `i + 1`。 */
function skip(code: string, i: number): number {
  const c = code[i];
  if (c === '"' || c === "'" || c === '`') {
    for (let j = i + 1; j < code.length; j++) {
      if (code[j] === '\\') j++;
      else if (code[j] === c) return j + 1;
    }
    throw new Error('unterminated string');
  }
  if (code.startsWith('/*', i)) {
    const end = code.indexOf('*/', i + 2);
    if (end < 0) throw new Error('unterminated comment');
    return end + 2;
  }
  return i + 1;
}

/**
 * 只保留 `keep` 里的粗细后的 `code`（一个图标的定义）；`code` 不是图标的定义时为 null。
 * 定义的格式认不出，或者定义里的粗细都不在 `keep` 中时抛出异常。
 */
export function dropWeights(code: string, keep: readonly string[]): string | null {
  const open = code.indexOf('new Map([');
  if (open < 0) return null;
  const entries: { from: number; to: number; weight: string }[] = [];
  let i = open + 'new Map(['.length;
  for (;;) {
    while (i < code.length && /[\s,]/.test(code[i])) i++;
    if (code[i] === ']') break;
    if (code[i] !== '[') throw new Error('unexpected icon definition at ' + i);
    // 一项是 `[ "weight", element ]`
    const from = i;
    let depth = 0;
    let weight = '';
    while (i < code.length) {
      const c = code[i];
      if (c === '[') { depth++; i++; }
      else if (c === ']') { depth--; i++; if (depth === 0) break; }
      else if (c === '"' && !weight) { const end = skip(code, i); weight = code.slice(i + 1, end - 1); i = end; }
      else i = skip(code, i);
    }
    entries.push({ from, to: i, weight });
  }
  const kept = entries.filter(e => keep.includes(e.weight));
  if (!kept.length) throw new Error('an icon with none of the weights kept');
  return code.slice(0, entries[0].from) + kept.map(e => code.slice(e.from, e.to)).join(',\n  ') + code.slice(entries.at(-1)!.to);
}

interface OpenTag {
  /** 标签的属性部分，不含标签名。标签没有结束时为空。 */
  attrs: string;
  /** 没有 `>` 结束这个标签时为 false：这时无法知道粗细。 */
  closed: boolean;
  /** 紧跟在标签之后的位置；标签没有结束时，是紧跟在 `<name` 之后的位置。 */
  next: number;
}

/** 从 `from` 处的 `<` 开始的开始标签；跳过字符串和 `{…}` 里的 `>`，所以 `=>` 不会被当成标签的结束。 */
function openTag(text: string, from: number): OpenTag {
  let i = from + 1;
  while (i < text.length && /[\w$]/.test(text[i])) i++;
  const nameEnd = i;
  const start = i;
  let brace = 0;
  try {
    while (i < text.length) {
      const c = text[i];
      if (c === '"' || c === "'" || c === '`') { i = skip(text, i); continue; }
      if (c === '{') { brace++; i++; continue; }
      if (c === '}') {
        if (brace === 0) break;
        brace--;
        i++;
        continue;
      }
      if (c === '>' && brace === 0) return { attrs: text.slice(start, i), closed: true, next: i + 1 };
      i++;
    }
  } catch { /* 字符串没有结束：读不出这个标签 */ }
  return { attrs: '', closed: false, next: nameEnd };
}

/** 标签本身展开了属性（`{...props}`）时为 true；表达式里的展开不算。 */
function spreadsProps(attrs: string): boolean {
  let brace = 0;
  try {
    for (let i = 0; i < attrs.length; i++) {
      const c = attrs[i];
      if (c === '"' || c === "'" || c === '`') { i = skip(attrs, i) - 1; continue; }
      if (c === '{') {
        if (brace === 0 && attrs.slice(i + 1).trimStart().startsWith('...')) return true;
        brace++;
      } else if (c === '}') brace--;
    }
  } catch { return true; }
  return false;
}

/**
 * 一个标签上写出的粗细。结束了的标签没有 `weight` 时为 `regular`。展开属性、没有结束的标签，或者 `weight`
 * 的值里没有写出粗细的名字时，保留全部粗细：构建不能去掉网页可能画出的粗细。
 */
function drawnWeights(tag: OpenTag): string[] {
  if (!tag.closed || spreadsProps(tag.attrs)) return [...ICON_WEIGHTS];
  const at = tag.attrs.search(/\bweight\s*=/);
  if (at < 0) return ['regular'];
  let i = tag.attrs.indexOf('=', at) + 1;
  while (i < tag.attrs.length && /\s/.test(tag.attrs[i])) i++;
  const c = tag.attrs[i];
  if (c === '"' || c === "'") {
    try {
      const end = skip(tag.attrs, i);
      return [tag.attrs.slice(i + 1, end - 1)];
    } catch { return [...ICON_WEIGHTS]; }
  }
  if (c !== '{') return [...ICON_WEIGHTS];
  let depth = 0;
  const start = i;
  try {
    for (; i < tag.attrs.length; i++) {
      const ch = tag.attrs[i];
      if (ch === '"' || ch === "'" || ch === '`') { i = skip(tag.attrs, i) - 1; continue; }
      if (ch === '{') depth++;
      else if (ch === '}') { depth--; if (depth === 0) { i++; break; } }
    }
  } catch { return [...ICON_WEIGHTS]; }
  if (depth !== 0) return [...ICON_WEIGHTS];
  const named = [...tag.attrs.slice(start + 1, i - 1).matchAll(/['"]([A-Za-z]+)['"]/g)].map(match => match[1]);
  // `weight={variable}` 运行时可能是三种中的任何一种
  return named.length ? named : [...ICON_WEIGHTS];
}

/** 去掉每个 `<name` 标签后的 `text`。每个标签都交给 `visit`，包括没有结束的标签。 */
function visitTags(text: string, name: string, visit: (tag: OpenTag) => void): string {
  let out = '';
  let cursor = 0;
  for (const match of text.matchAll(new RegExp(`<${name}\\b`, 'g'))) {
    const at = match.index ?? 0;
    out += text.slice(cursor, at);
    const tag = openTag(text, at);
    visit(tag);
    cursor = tag.next;
  }
  return out + text.slice(cursor);
}

function phosphorImports(text: string): Map<string, string> {
  const imported = new Map<string, string>();
  for (const match of text.matchAll(/import\s*\{([^}]+)\}\s*from\s*['"]@phosphor-icons\/react['"]/g)) {
    for (const raw of match[1].split(',')) {
      const trimmed = raw.trim();
      if (!trimmed || trimmed.startsWith('type ')) continue;
      const spec = trimmed.match(/^(\w+)(?:\s+as\s+(\w+))?$/);
      if (!spec) continue;
      imported.set(spec[2] ?? spec[1], spec[1]);
    }
  }
  return imported;
}

/** 去掉注释、引号里的文字和 JSX 文字后的源码，界面文字里的词就不会被当成用到了图标。 */
function codeOnly(text: string): string {
  // 注释和字符串按源码的顺序一次匹配，谁先出现先算谁：`//` 注释里的引号不开始字符串，字符串里的 `//` 也不开始注释。
  // 单引号和双引号的字符串不跨行，没有配对的引号最多只影响它所在的一行（#1354）
  return text
    .replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*|'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\\n])*"|`(?:\\[\s\S]|[^`\\])*`/g, found =>
      found.startsWith('/') ? ' ' : found[0] + found[0])
    .replace(/>([^<{]*)</g, '><');
}

function addWeights(uses: Map<string, Set<string>>, icon: string, weights: readonly string[]): void {
  let have = uses.get(icon);
  if (!have) uses.set(icon, (have = new Set()));
  for (const weight of weights) have.add(weight);
}

/**
 * 每个 Phosphor 图标画出的粗细，以导出名（`Gear`）为键。没有 `weight` 的标签算作 `regular`。
 * 放进对象（`icon: Gear`）再经别名画出的图标取别名的标签上写的粗细（侧栏和手机导航是 `fill` 和 `regular`）；
 * 交给页面标题（`ScrollPage` 的 `icon`）的取 `regular`。展开属性或没有结束的标签保留全部粗细，
 * 以其他方式用到的图标也是。
 */
export function iconUses(files: readonly { text: string }[]): Map<string, string[]> {
  const uses = new Map<string, Set<string>>();
  for (const { text } of files) {
    const imported = phosphorImports(text);
    if (!imported.size) continue;
    for (const [local, icon] of imported) {
      const withoutTags = visitTags(text, local, tag => addWeights(uses, icon, drawnWeights(tag)));
      let rest = withoutTags.replace(/import\s*\{[^}]+\}\s*from\s*['"]@phosphor-icons\/react['"]/g, '');
      rest = codeOnly(rest);
      rest = rest.replace(new RegExp(`\\bicon:\\s*${local}\\b`, 'g'), '');
      rest = rest.replace(new RegExp(`\\bicon=\\{${local}\\}`, 'g'), '');
      if (new RegExp(`\\b${local}\\b`).test(rest)) addWeights(uses, icon, ICON_WEIGHTS);
    }
    const stored: string[] = [];
    const aliases = new Set<string>();
    for (const match of text.matchAll(/\bicon:\s*(\w+)/g)) {
      const local = match[1];
      const icon = imported.get(local);
      if (icon) stored.push(icon);
      else aliases.add(local);
    }
    for (const match of text.matchAll(/\b(?:const|let)\s+(\w+)\s*=\s*[\w.]+\.icon\b/g)) aliases.add(match[1]);
    if (stored.length && aliases.size) {
      const drawn = new Set<string>();
      for (const alias of aliases) visitTags(text, alias, tag => { for (const weight of drawnWeights(tag)) drawn.add(weight); });
      for (const icon of stored) addWeights(uses, icon, drawn.size ? [...drawn] : ICON_WEIGHTS);
    }
    for (const match of text.matchAll(/\bicon=\{(\w+)\}/g)) {
      const icon = imported.get(match[1]);
      if (!icon) continue;
      const host = text.slice(0, match.index).match(/<([A-Z]\w*)\b[^<]*$/);
      addWeights(uses, icon, host?.[1] === 'ScrollPage' ? ['regular'] : ICON_WEIGHTS);
    }
  }
  return new Map([...uses].map(([icon, weights]) => [icon, [
    ...ICON_WEIGHTS.filter(weight => weights.has(weight)),
    ...[...weights].filter(weight => !ICON_WEIGHTS.includes(weight)).sort(),
  ]]));
}

/** `root` 下可能画出图标的源文件。测试不算：测试不进发布的构建。 */
export function readIconSources(root: string): { text: string }[] {
  const out: { text: string }[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) walk(path);
      else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) out.push({ text: readFileSync(path, 'utf8') });
    }
  };
  walk(root);
  return out;
}

export function iconWeights(keep: readonly string[] = ICON_WEIGHTS): Plugin {
  let build = false;
  let uses: Map<string, string[]> | null = null;
  return {
    name: 'weflow-icon-weights',
    configResolved(config) {
      build = config.command === 'build';
    },
    transform(code, id) {
      const file = id.match(/@phosphor-icons[\\/]react[\\/]dist[\\/]defs[\\/](\w+)\.es\.js/);
      if (!file) return null;
      // 开发服务器保留网页画的三种粗细：图标定义的转换结果会被缓存，改了页面上的 `weight` 后不会重新裁剪。
      let weights = keep;
      if (build && keep === ICON_WEIGHTS) {
        uses ??= iconUses(readIconSources(join(process.cwd(), 'src')));
        weights = uses.get(file[1]) ?? keep;
      }
      const trimmed = dropWeights(code, weights);
      return trimmed === null ? null : { code: trimmed, map: null };
    },
  };
}
