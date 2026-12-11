// 脚本测试用的工作区（#1324）：把 `scripts/` 下的一个脚本复制到临时目录，旁边放上它要读的文件，
// 再像 CI 那样用 Bun 运行它。脚本按自己所在的位置找 `contract/`、`src/`，所以读写的都是这个临时目录。
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { onTestFinished } from '#test';

/** 一个放着脚本和文件的临时目录：运行脚本、读写其中的文件。 */
export interface Sandbox {
  dir: string;
  run(...args: string[]): { code: number; out: string; err: string };
  write(path: string, text: string): void;
  read(path: string): string;
}

/**
 * 复制 `scripts/<script>`，并写入 `files`（相对临时目录的路径和内容）。只在用例里调用：
 * 目录在这个用例结束时删除，一个用例建几个都一样（#1744）。
 */
export function sandbox(script: string, files: Record<string, string>): Sandbox {
  const dir = mkdtempSync(join(tmpdir(), 'weflow-script-'));
  onTestFinished(() => rmSync(dir, { recursive: true, force: true }));
  const write = (path: string, text: string) => {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  mkdirSync(join(dir, 'scripts'), { recursive: true });
  copyFileSync(join(import.meta.dir, script), join(dir, 'scripts', script));
  for (const [path, text] of Object.entries(files)) write(path, text);
  return {
    dir,
    run(...args) {
      const done = Bun.spawnSync([process.execPath, join(dir, 'scripts', script), ...args], { cwd: dir, stdout: 'pipe', stderr: 'pipe' });
      return { code: done.exitCode, out: done.stdout.toString(), err: done.stderr.toString() };
    },
    write,
    read: path => readFileSync(join(dir, path), 'utf8'),
  };
}
