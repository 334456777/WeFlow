// 通讯录页打开后读取的 `weflow serve` 的联系人列表（#205）：与其他页面读的是同一份（`contactList`），
// 按服务端和账号保留。
import { t } from '../i18n';
import { contactList, type Contact } from '../api/contacts';
import { usePageRead, type PageRead } from '../usePageRead';

/** 联系人列表的读取状态：还没读、正在读、已读到，或者失败的原因。 */
export type ContactsState = PageRead<{ contacts: Contact[] }>;

/** `enabled` 之后的联系人列表，以及重新读取它的函数（不用 `contactList` 保留的结果）。 */
export function useContacts(enabled: boolean, scope: number): [ContactsState, () => void] {
  return usePageRead(enabled, scope, (_signal, again) => contactList(again).then(contacts => ({ contacts })), t('读取通讯录失败'));
}
