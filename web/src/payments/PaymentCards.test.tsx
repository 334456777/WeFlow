// 微信支付页（#204）：日期范围和选中的商户、合计、导出成文件，以及分批画出的记录列表。
import { useRef, useState } from 'react';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from '#test';
import type { Payment } from '../api/pay';
import { PaymentsExport, PaymentsFilter, PaymentsSummary, payFilterSummary } from './PaymentCards';
import { PaymentList } from './PaymentList';
import { ALL_PAYMENTS, type PayFilter } from './usePayments';

// 不改 `process.env.TZ`：i18n 缓存着按之前的时区创建的日期格式，日历上日子的名字和日期的分组会差一天
beforeEach(() => { vi.useFakeTimers({ toFake: ['Date'], now: new Date(2026, 9, 20, 10) }); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); vi.useRealTimers(); });

/** 2026-10-19 起每过一小时往前的一笔：多数是付出的钱，每第五笔退款，每第七笔没写金额。 */
const payment = (i: number): Payment => ({
  id: 'p' + i, time: new Date(2026, 9, 19, 23).getTime() / 1000 - i * 3600, title: i % 5 === 0 ? '退款到账' : '付款成功',
  merchant: i % 2 ? '瑞幸咖啡' : '盒马', amount: i % 7 === 3 ? null : 1250 + i, refund: i % 5 === 0, method: '零钱', status: '支付成功',
  lines: [{ label: '收款方', value: '瑞幸咖啡' }, { label: '交易单号', value: '42000' + i }, { label: '', value: '如有疑问请联系商户' }],
});

describe('the cards of the WeChat Pay page (#204)', () => {
  it('sets the dates at once, shows the merchant picked from the list, and clears both', () => {
    const changes: PayFilter[] = [];
    function Card() {
      const [filter, setFilter] = useState<PayFilter>({ ...ALL_PAYMENTS, merchant: '瑞幸咖啡' });
      return <PaymentsFilter filter={filter} onChange={next => { changes.push(next); setFilter(next); }} />;
    }
    render(<Card />);
    expect(document.querySelector('.pay-filter-merchant')?.textContent).toBe('瑞幸咖啡');
    fireEvent.click(screen.getByRole('button', { name: /^开始日期/ }));
    fireEvent.click(screen.getByRole('gridcell', { name: /^2026年10月12日/ }));
    fireEvent.click(screen.getByRole('gridcell', { name: /^2026年10月18日/ }));
    expect(changes.at(-1)).toEqual({ merchant: '瑞幸咖啡', from: '2026-10-12', to: '2026-10-18' });
    expect(payFilterSummary(changes.at(-1)!)).toBe('瑞幸咖啡 · 按日期');
    fireEvent.click(screen.getByRole('button', { name: '清除筛选' }));
    expect(changes.at(-1)).toEqual(ALL_PAYMENTS);
    expect(document.querySelector('.pay-filter-merchant')).toBeNull();
    expect(screen.queryByRole('button', { name: '清除筛选' })).toBeNull();
    expect(payFilterSummary(ALL_PAYMENTS)).toBe('全部');
  });

  it('adds up what was paid and refunded, and counts the ones without an amount', () => {
    const { rerender } = render(<PaymentsSummary payments={null} />);
    expect(screen.getByLabelText('正在读取支付记录').getAttribute('aria-busy')).toBe('true');
    const shown = () => Object.fromEntries(Array.from(document.querySelectorAll('dl > div'), row => [row.querySelector('dt')!.textContent, row.querySelector('dd')!.textContent]));
    rerender(<PaymentsSummary payments={[payment(1), payment(2), payment(3), payment(5)]} />);
    // 第 3 笔没写金额，第 5 笔是退款
    expect(shown()).toEqual({ 笔数: '4 笔', 支出: '¥25.03', 退款: '¥12.55', 净支出: '¥12.48', 未写金额: '1 笔' });
    rerender(<PaymentsSummary payments={[payment(1)]} />);
    expect(shown()).toEqual({ 笔数: '1 笔', 支出: '¥12.51' });
  });

  it('saves the records chosen as a file named by the filter, again when asked, and gives up the old file for a new format', async () => {
    const made: { url: string; type: string }[] = [];
    vi.spyOn(URL, 'createObjectURL').mockImplementation(blob => { made.push({ url: 'blob:' + made.length, type: (blob as Blob).type }); return 'blob:' + (made.length - 1); });
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const saved: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) { saved.push(this.download); });
    const filter: PayFilter = { merchant: '瑞幸咖啡', from: '2026-10-01', to: '2026-10-19' };
    const { unmount } = render(<PaymentsExport payments={[payment(1), payment(3)]} filter={filter} />);
    expect(document.querySelector('.card-lead')?.textContent).toBe('2 笔支付记录');
    fireEvent.click(screen.getByRole('button', { name: '导出筛选结果' }));
    await act(async () => {});
    expect(saved).toEqual(['微信支付_瑞幸咖啡_2026-10-01_2026-10-19.xlsx']);
    const note = screen.getByRole('status');
    expect(note.textContent).toBe(' 已保存 微信支付_瑞幸咖啡_2026-10-01_2026-10-19.xlsx，再次下载');
    expect(within(note).getByRole('link', { name: '再次下载' }).getAttribute('href')).toBe('blob:0');

    fireEvent.click(within(screen.getByRole('group', { name: '导出格式' })).getByRole('button', { name: 'JSON' }));
    // 换了格式：之前的文件不再给出，它的地址释放掉
    expect(screen.queryByRole('status')).toBeNull();
    expect(revoked).toHaveBeenCalledWith('blob:0');
    fireEvent.click(screen.getByRole('button', { name: '导出筛选结果' }));
    await act(async () => {});
    expect(saved.at(-1)).toBe('微信支付_瑞幸咖啡_2026-10-01_2026-10-19.json');
    expect(made.map(m => m.type)).toEqual(['application/vnd.openxmlformats-officedocument.spreadsheetml.sheet', 'application/json;charset=utf-8']);
    unmount();
    expect(revoked).toHaveBeenCalledWith('blob:1');
  });

  it('cannot export when nothing is chosen, and says why when the browser cannot save the file', async () => {
    const { rerender } = render(<PaymentsExport payments={[]} filter={ALL_PAYMENTS} />);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '导出筛选结果' }).disabled).toBe(true);
    rerender(<PaymentsExport payments={null} filter={ALL_PAYMENTS} />);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '导出筛选结果' }).disabled).toBe(true);
    expect(document.querySelector('.card-lead')?.textContent).toBe('支付记录');
    vi.spyOn(URL, 'createObjectURL').mockImplementation(() => { throw new TypeError('这个浏览器不能生成下载的文件'); });
    rerender(<PaymentsExport payments={[payment(1)]} filter={ALL_PAYMENTS} />);
    fireEvent.click(within(screen.getByRole('group', { name: '导出格式' })).getByRole('button', { name: 'HTML' }));
    fireEvent.click(screen.getByRole('button', { name: '导出筛选结果' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('这个浏览器不能生成下载的文件');
  });
});

describe('the list of WeChat Pay records (#204)', () => {
  /** 记录列表和它滚动的面板；`observe` 收到面板快滚到末尾时的回调。 */
  function List({ payments, narrowed = false }: { payments: Payment[]; narrowed?: boolean }) {
    const pane = useRef<HTMLElement>(null);
    return <section ref={pane}><PaymentList payments={payments} scroller={pane} narrowed={narrowed} /></section>;
  }

  it('draws sixty records at first and more as the end comes near or is asked for, by day, newest first', () => {
    const near: (() => void)[] = [];
    vi.stubGlobal('IntersectionObserver', class {
      constructor(callback: (entries: { isIntersecting: boolean }[]) => void) { near.push(() => callback([{ isIntersecting: true }])); }
      observe() {}
      disconnect() {}
    });
    const payments = Array.from({ length: 130 }, (_, i) => payment(i));
    render(<List payments={payments} />);
    const cards = () => document.querySelectorAll('.pay-card');
    expect(cards()).toHaveLength(60);
    // 按天分组：第一天（10 月 19 日）是从 23 点往前的 24 笔
    expect(Array.from(document.querySelectorAll('.date-separator'), d => d.textContent).slice(0, 2)).toEqual(['昨天', '10月18日 周日']);
    act(() => near.at(-1)!());
    expect(cards()).toHaveLength(120);
    fireEvent.click(screen.getByRole('button', { name: '显示更早的记录' }));
    expect(cards()).toHaveLength(130);
    expect(screen.getByText('共 130 笔')).toBeTruthy();
  });

  it('shows a card with its merchant, amount and the lines of the notice not shown already', () => {
    render(<List payments={[payment(1), payment(3), payment(5)]} />);
    expect(screen.getByRole('article', { name: '瑞幸咖啡，12.51 元' }).querySelector('.pay-amount')?.textContent).toBe('-12.51');
    expect(screen.getByRole('article', { name: '瑞幸咖啡，退款 12.55 元' }).querySelector('.pay-amount')?.textContent).toBe('+12.55');
    // 没写金额的只写商户
    expect(screen.getByRole('article', { name: '瑞幸咖啡' }).querySelector('.pay-amount')).toBeNull();
    const lines = Array.from(screen.getByRole('article', { name: '瑞幸咖啡，12.51 元' }).querySelectorAll('.pay-lines > div'), l => l.textContent);
    expect(lines).toEqual(['方式零钱', '状态支付成功', '交易单号420001', '如有疑问请联系商户']);
    expect(screen.getByText('共 3 笔')).toBeTruthy();
  });

  it('says whether there are no records at all or none for the filter', () => {
    const { rerender } = render(<List payments={[]} />);
    expect(screen.getByText('本机没有支付记录。')).toBeTruthy();
    rerender(<List payments={[]} narrowed />);
    expect(screen.getByText('没有符合筛选条件的支付记录。')).toBeTruthy();
  });
});
