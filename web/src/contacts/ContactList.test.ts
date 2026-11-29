import { describe, expect, it } from '#test';
import type { Contact } from '../api/contacts';
import { contactLine } from './ContactList';

const CONTACTS: Contact[] = [
  { username: 'wxid_b', displayName: '小陈', remark: '小陈', nickname: '陈屿', alias: 'ChenYu', region: '中国 上海', type: 'friend' },
  { username: 'g@chatroom', displayName: '家人群', type: 'group' },
  { username: 'wxid_c', displayName: '秋秋', nickname: '秋秋', type: 'friend' },
  { username: 'gh_x', displayName: '城市手记', detailDescription: '一条小街', type: 'official' },
  { username: 'wxid_d', displayName: '阿杰', type: 'former_friend' },
];

describe('contacts', () => {
  it('says under the name the nickname a remark hides and the region, else the kind', () => {
    expect(CONTACTS.map(contactLine)).toEqual(['陈屿 · 中国 上海', '群聊', '好友', '一条小街', '曾经的好友']);
  });
});
