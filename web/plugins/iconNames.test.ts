import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from '#test';
import { dropDisplayNames } from './iconNames';

const dist = join(import.meta.dir, '..', 'node_modules/@phosphor-icons/react/dist');

describe('the icon names (#783)', () => {
  it('drops the name of every icon component and of their base, and nothing else', async () => {
    const files = [...readdirSync(join(dist, 'csr')).filter(name => name.endsWith('.es.js')).map(name => join(dist, 'csr', name)), join(dist, 'lib/IconBase.es.js')];
    expect(files.length).toBeGreaterThan(1000);
    // 一千多个文件同时读：负载高时一个个读会超过默认的 5 秒
    const codes = await Promise.all(files.map(file => Bun.file(file).text()));
    // 每个文件去掉的正好是给名字赋值的那一行
    const wrong = files.filter((_, i) => {
      const trimmed = dropDisplayNames(codes[i]);
      const kept = new Set(trimmed.split('\n'));
      return trimmed.includes('displayName') || codes[i].split('\n').filter(line => !kept.has(line)).length !== 1;
    });
    expect(wrong).toEqual([]);
  }, 30_000);
});
