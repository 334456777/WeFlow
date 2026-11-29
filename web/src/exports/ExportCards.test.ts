import { describe, expect, it } from '#test';
import { DEFAULT_BATCH, exportParams } from './ExportCards';

describe('the export formats, several at once (#342)', () => {
  it('packs several files, or media with one, into a zip', () => {
    expect(DEFAULT_BATCH.media).toEqual([]);
    expect(exportParams('wxid_a', { ...DEFAULT_BATCH, media: ['image', 'file'] })).toMatchObject({ format: ['html'], media: ['image', 'file'], zip: true });
    expect(exportParams('wxid_a', DEFAULT_BATCH).zip).toBeUndefined();
    expect(exportParams('wxid_a', DEFAULT_BATCH).media).toBeUndefined();
  });
});
