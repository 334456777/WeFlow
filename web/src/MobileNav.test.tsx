import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from '#test';
import { AddressBook, ChatCircleDots, Gear, Wallet } from '@phosphor-icons/react';
import { MobileBar, MobileNav, type NavMarks } from './MobileNav';

afterEach(cleanup);

const items = [
  { id: 'chat', label: '聊天', icon: ChatCircleDots },
  { id: 'contacts', label: '通讯录', icon: AddressBook },
  { id: 'payments', label: '微信支付', icon: Wallet },
  { id: 'settings', label: '设置', icon: Gear },
] as const;
type Id = typeof items[number]['id'];

function Nav({ onSelect, marks }: { onSelect(id: Id): void; marks?: NavMarks<Id> }) {
  const [current, setCurrent] = useState<Id>('chat');
  const [open, setOpen] = useState(false);
  return <MobileNav items={items} tabs={['chat', 'contacts']} current={current} status={<span>实时</span>} marks={marks} open={open} onOpen={setOpen}
    onSelect={id => { setCurrent(id); onSelect(id); }} />;
}

describe('the navigation on a phone (#335)', () => {
  it('shows the tabs, the current one marked, and 「更多」 for the rest', () => {
    render(<Nav onSelect={vi.fn()} />);
    const tabs = screen.getAllByRole('button');
    expect(tabs.map(t => t.textContent)).toEqual(['聊天', '通讯录', '更多']);
    expect(tabs[0].getAttribute('aria-current')).toBe('page');
    expect(tabs[2].getAttribute('aria-current')).toBeNull();
  });

  it('opens the other pages from 「更多」, and names the one chosen there on the tab', () => {
    const onSelect = vi.fn();
    render(<Nav onSelect={onSelect} />);
    fireEvent.click(screen.getByRole('button', { name: '更多' }));
    const sheet = screen.getByRole('dialog', { name: '更多页面', hidden: true });
    expect([...sheet.querySelectorAll('.nav-sheet-item')].map(b => b.textContent)).toEqual(['微信支付', '设置']);
    expect(sheet.textContent).toContain('实时');
    fireEvent.click(screen.getByRole('button', { name: '设置', hidden: true }));
    expect(onSelect).toHaveBeenCalledWith('settings');
    const more = screen.getAllByRole('button', { hidden: true }).at(2)!;
    expect(more.textContent).toBe('设置');
    expect(more.getAttribute('aria-current')).toBe('page');
  });

  it('marks a page of 「更多」 there and on 「更多」 itself, and a page with a tab on its tab (#1533)', () => {
    render(<Nav onSelect={vi.fn()} marks={{ settings: '有未识别的内容' }} />);
    const marked = () => screen.getAllByRole('button', { hidden: true }).filter(b => b.querySelector('.nav-mark')).map(b => [b.textContent, b.getAttribute('aria-description')]);
    expect(marked()).toEqual([['更多', '有未识别的内容']]);
    fireEvent.click(screen.getByRole('button', { name: '更多' }));
    expect(marked()).toEqual([['更多', '有未识别的内容'], ['设置', '有未识别的内容']]);
    cleanup();
    render(<Nav onSelect={vi.fn()} marks={{ contacts: '有新的朋友' }} />);
    expect(marked()).toEqual([['通讯录', '有新的朋友']]);
  });

  it('puts the way back over a detail', () => {
    const onBack = vi.fn();
    render(<MobileBar label="返回对话列表" title="林沐" onBack={onBack} />);
    fireEvent.click(screen.getByRole('button', { name: '返回对话列表' }));
    expect(onBack).toHaveBeenCalledTimes(1);
    expect(screen.getByText('林沐')).toBeTruthy();
  });
});
