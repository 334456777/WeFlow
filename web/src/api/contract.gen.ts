// 由 scripts/contract.ts 按 contract/openapi.json 生成（#399），不要手改。
// weflow-cli 重写契约之后，`bun run contract` 重新写出这个文件。

/** 契约的 API 版本，即 `/health` 的 `apiVersion`。 */
export const CONTRACT_API_VERSION = "4";

/** `chat sessions` 中的一个会话，从新到旧排列。 */
export interface Session {
  /** 对方的 wxid；群聊为 `…@chatroom`，公众号为 `gh_…`。 */
  username: string;
  /** 会话表中这一行的类型；从联系人补上的会话（会话表中没有的公众号等）为 0。 */
  type: number;
  /** 在微信中还没读的消息数；公众号没有这一列，按最近收到的消息估算。 */
  unreadCount: number;
  /** 列表显示的最后一条消息；会话表中没有摘要时为消息类型的标签（如 `[图片]`）。 */
  summary: string;
  /** 列表排序所依据的时间（公众号不早于最后一条消息的时间）；从联系人补上、没有消息的会话为 0。 */
  sortTimestamp: number;
  /** 最后一条消息的时间；会话表的行中没有时取 `sortTimestamp`，从联系人补上、没有消息的会话为 0。 */
  lastTimestamp: number;
  /** 最后一条消息的类型，与消息的 `localType` 相同。 */
  lastMsgType: number;
  /** 公众号的会话大约有多少条消息，按它的消息表中的条数算出；会话表不给出消息数，其他会话和没有消息的公众号省略。 */
  messageCountHint?: number;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 群聊中最后一条消息的发送者。 */
  lastMsgSender?: string;
  /** 群聊中最后一条消息的发送者的名字。 */
  lastSenderDisplayName?: string;
  /** 账号自己的 wxid（裸 wxid）。 */
  selfWxid: string;
  /** 会话头像的地址；没有时省略。 */
  avatarUrl?: string;
}

/** 聊天窗口显示的一条消息（带 `parsed` 的 `chat messages`、`chat message` 和 `chat search`）。 */
export interface ParsedMessage {
  /** 本地 ID，即消息在所在分片的会话表中的行号；与 `createTime` 一起是 `chat message` 的键。 */
  localId: number;
  /** 十进制的服务器 ID：可能超过 2^53，所以是字符串。 */
  serverId: string;
  /** 消息类型（1 文本、3 图片、34 语音、43 视频、47 表情、49 app 消息、10000 系统消息等）。 */
  localType: number;
  /** 发送时间。 */
  createTime: number;
  /** 消息在聊天窗口中的排序位置，通常是毫秒的发送时间加一个计数；微信没有保存时是毫秒的发送时间。 */
  sortSeq: number;
  /** 账号自己发的为 1，收到的为 0。 */
  isSend: number;
  /** 发送者：取行的发送者列，没有时取内容开头的 `<发送者>:`；都没有时为 null。 */
  senderUsername: string | null;
  /** 聊天窗口显示的文字。 */
  parsedContent: string;
  /** 微信保存的消息原文（常是 XML）。 */
  rawContent: string;
  /** 表情在微信服务器上的地址。 */
  emojiCdnUrl?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 回复所引用的内容，与导出写的预览相同：回复，以及回复某条消息的图片、语音、视频、表情和位置都有这一项。 */
  quotedContent?: string;
  /** 被引用的人的名字。 */
  quotedSender?: string;
  /** 图片的 MD5（小写），取自它的 XML。 */
  imageMd5?: string;
  /** 图片的 `.dat` 文件名，取自行的 `packed_info` 或 XML。 */
  imageDatName?: string;
  /** 视频的 MD5（小写），视频文件以它命名。 */
  videoMd5?: string;
  /** 语音的时长，四舍五入到秒。 */
  voiceDurationSeconds?: number;
  /** 语音在微信里「转文字」转出的文字，取自行的 `packed_info_data`；只有在微信里转过文字的语音才有（#1714）。 */
  voiceTranscript?: string;
  /** 图片在微信服务器上的 AES 密钥（`<img aeskey>`）。 */
  aesKey?: string;
  /** 图片的加密版本（`<img encryver>`）。 */
  encrypVer?: number;
  /** 图片或表情的缩略图在微信服务器上的地址。 */
  cdnThumbUrl?: string;
  /** 名片分享的用户名。 */
  cardUsername?: string;
  /** 名片上显示的昵称。 */
  cardNickname?: string;
  /** 名片头像的地址。 */
  cardAvatarUrl?: string;
  /** 位置的纬度。 */
  locationLat?: number;
  /** 位置的经度。 */
  locationLng?: number;
  /** 位置的地点名称（`poiname`）。 */
  locationPoiname?: string;
  /** 位置的标签（`label`），即微信显示的地址。 */
  locationLabel?: string;
  /**
   * `<appmsg>` 的 `<type>`：`5` 链接，`6` 文件，`19` 聊天记录，`33`、`36` 小程序，`57` 引用，`2000` 转账，
   * `2001` 红包等。
   */
  xmlType?: string;
  /** 标题：链接或小程序的标题、文件名、转账的备注（没有备注时为金额）。 */
  linkTitle?: string;
  /** 点开时打开的地址。 */
  linkUrl?: string;
  /** 缩略图的地址。 */
  linkThumb?: string;
  /**
   * 种类：`link`、`official-link`、`file`、`music`、`location`、`location-share`、`miniapp`、`chat-record`、
   * `transfer`、`red-packet`、`gift`、`finder`、`quote`、`announcement`、`solitaire` 或 `card`。
   */
  appMsgKind?: string;
  /**
   * 内容说明它是系统消息（包括拍一拍）、类型却不是系统消息的消息为 `true`，其他消息省略；
   * 类型是系统消息的看 `localType`（低 32 位为 10000 或 10002）。
   */
  isSystem?: boolean;
  /** 描述（`<des>`）；视频号没有时为视频号内容的描述。 */
  appMsgDesc?: string;
  /** 发出它的应用的名称（`<appname>`）。 */
  appMsgAppName?: string;
  /** 来源的名称（`<sourcename>`，没有时为 `<sourcedisplayname>`），如公众号、小程序的名称。 */
  appMsgSourceName?: string;
  /** 来源账号的用户名（`<sourceusername>`）。 */
  appMsgSourceUsername?: string;
  /** 缩略图或封面的地址。 */
  appMsgThumbUrl?: string;
  /** 歌曲的地址（`<musicurl>`、`<playurl>`）。 */
  appMsgMusicUrl?: string;
  /** 数据的地址（`<dataurl>`、`<lowurl>`）。 */
  appMsgDataUrl?: string;
  /** 消息自己的 XML 中写的地点（`<location>` 的 `label` 或 `poiname`）。 */
  appMsgLocationLabel?: string;
  /** 视频号账号的名称。 */
  finderNickname?: string;
  /** 视频号账号的用户名。 */
  finderUsername?: string;
  /** 视频号视频的封面。 */
  finderCoverUrl?: string;
  /** 视频号账号头像的地址。 */
  finderAvatar?: string;
  /** 视频号视频的时长，单位为秒。 */
  finderDuration?: number;
  /** 歌曲的专辑封面。 */
  musicAlbumUrl?: string;
  /** 歌曲的播放地址：依次取 `<musicurl>`、`<playurl>`、`<dataurl>`、`<lowurl>`、`<url>`。 */
  musicUrl?: string;
  /** 礼物的图片。 */
  giftImageUrl?: string;
  /** 礼物的祝福语。 */
  giftWish?: string;
  /** 礼物的价格，即消息中写的原文。 */
  giftPrice?: string;
  /** 文件名。 */
  fileName?: string;
  /** 文件大小，单位为字节。 */
  fileSize?: number;
  /** 文件的扩展名，不带点。 */
  fileExt?: string;
  /** 文件的 MD5，小写。 */
  fileMd5?: string;
  /** 转账的付款方。 */
  transferPayerUsername?: string;
  /** 转账的收款方。 */
  transferReceiverUsername?: string;
  /** 聊天记录的标题；没有时为「聊天记录」。 */
  chatRecordTitle?: string;
  /** 消息的键：同一条消息在每台机器上的键都相同。键的内容不透明，只用来比较。 */
  messageKey: string;
  /**
   * 消息在会话中的位置（游标）：作为 `before` 或 `after` 传入，就能读取它前后的消息。
   * 它是不透明的，只有服务端解读它。
   */
  _cursor: string;
  /** 搜到的消息所在的会话，只在 `chat search` 中有。 */
  _session_id?: string;
}

/**
 * 微信保存的一条消息（不带 `parsed` 的 `chat messages`，`chat message` 的 `row`）。
 *
 * 各列按类型读出，内容已解压并解码成文字，发送者已换成用户名（#257、#492）。
 */
export interface MessageRow {
  /** 本地 ID，只在所在的消息库（`shard`）中唯一，不同的消息库之间可能相同。 */
  localId: number;
  /** 服务器 ID 的十进制字符串（可能超过 2^53）；消息没有时省略。 */
  serverId?: string;
  /** 消息类型，app 消息的子类型在高 32 位（`(sub << 32) | 49`）。 */
  localType: number;
  /** 在聊天顺序中的位置（毫秒时间加一个计数）；微信没有保存时省略。 */
  sortSeq?: number;
  /** 发送时间；微信没有保存时省略。 */
  createTime?: number;
  /** 微信的 `status` 列；微信没有保存时省略。 */
  status?: number;
  /** 发送者的用户名；微信的用户名表中没有对应的行时省略。 */
  sender?: string;
  /** 是否为账号所有者发的。 */
  isSend: boolean;
  /** 文字；不是文字的消息为它的 XML。已解压并解码。 */
  content: string;
  /** `msgsource` 的 XML（@ 了谁、群的人数等）；没有时省略。 */
  source?: string;
  /** 微信的 `packed_info_data` 列（protobuf），写成小写十六进制；没有时省略。 */
  packedInfo?: string;
  /** 所在消息库的分片号：`message_<n>.db` 为 n，`biz_message_<n>.db` 为 16777216 + n。 */
  shard: number;
  /**
   * 消息在会话中的位置（游标）：作为 `before` 或 `after` 传入，就能读取它前后的消息。
   * 它是不透明的，只有服务端解读它。
   */
  _cursor: string;
}

/** 不带 `parsed` 的 `chat search` 搜到的一条：微信保存的消息，以及它所在的会话。 */
export interface SearchHit {
  /** 本地 ID，只在所在的消息库（`shard`）中唯一，不同的消息库之间可能相同。 */
  localId: number;
  /** 服务器 ID 的十进制字符串（可能超过 2^53）；消息没有时省略。 */
  serverId?: string;
  /** 消息类型，app 消息的子类型在高 32 位（`(sub << 32) | 49`）。 */
  localType: number;
  /** 在聊天顺序中的位置（毫秒时间加一个计数）；微信没有保存时省略。 */
  sortSeq?: number;
  /** 发送时间；微信没有保存时省略。 */
  createTime?: number;
  /** 微信的 `status` 列；微信没有保存时省略。 */
  status?: number;
  /** 发送者的用户名；微信的用户名表中没有对应的行时省略。 */
  sender?: string;
  /** 是否为账号所有者发的。 */
  isSend: boolean;
  /** 文字；不是文字的消息为它的 XML。已解压并解码。 */
  content: string;
  /** `msgsource` 的 XML（@ 了谁、群的人数等）；没有时省略。 */
  source?: string;
  /** 微信的 `packed_info_data` 列（protobuf），写成小写十六进制；没有时省略。 */
  packedInfo?: string;
  /** 所在消息库的分片号：`message_<n>.db` 为 n，`biz_message_<n>.db` 为 16777216 + n。 */
  shard: number;
  /**
   * 消息在会话中的位置（游标）：作为 `before` 或 `after` 传入，就能读取它前后的消息。
   * 它是不透明的，只有服务端解读它。
   */
  _cursor: string;
  /** 消息所在的会话。 */
  _session_id: string;
}

/** 不带 `parsed` 的 `chat message`：微信保存的这条消息，以及查询命令列出它时的样子。 */
export interface MessageLookup {
  /** 微信保存的这条消息。 */
  row: MessageRow;
  /** 查询命令列出它时的样子。 */
  message: MessageView;
}

/**
 * 查询命令列出的一条消息（`chat resources`、`chat voice-messages`、`chat media-stream`，以及不带 `parsed` 的
 * `chat message`）。
 *
 * 含消息行的主要字段、消息的文字和媒体的标识。可选字段在消息没有时省略。
 */
export interface MessageView {
  /** 本地 ID，只在所在分片中唯一；与 `createTime` 一起是 `chat message` 查找消息所用的键。 */
  localId: number;
  /** 服务器 ID 的十进制字符串（可能超过 2^53）；消息没有服务器 ID 时为 `"0"`。 */
  serverId: string;
  /** 发送时间。 */
  createTime: number;
  /** 消息类型，与解析过的消息的 `localType` 相同。 */
  localType: number;
  /** 账号所有者发的为 1，否则为 0。 */
  isSend: number;
  /**
   * 发送者，与导出相同：系统消息和拍一拍中，撤回提示为撤回者，其他为会话；其余消息中，账号自己发的为账号，
   * 其他为行中的发送者，没有时为会话。
   */
  senderUsername: string;
  /** 微信保存的消息内容（常为 XML）。 */
  content: string;
  /** 消息的文字，写法与导出相同；没有文字时为 `null`。 */
  text: string | null;
  /** 图片的 MD5，与解析过的消息的 `imageMd5` 相同。 */
  imageMd5?: string;
  /** 图片的 `.dat` 文件名，与解析过的消息的 `imageDatName` 相同。 */
  imageDatName?: string;
  /** 视频的 MD5，视频文件以它命名，与解析过的消息的 `videoMd5` 相同。 */
  videoMd5?: string;
  /** 语音的时长，四舍五入到秒，与解析过的消息的 `voiceDurationSeconds` 相同；没有写明时长的和不是语音的省略。 */
  voiceDurationSeconds?: number;
  /** 语音在微信里「转文字」转出的文字，与解析过的消息的 `voiceTranscript` 相同；没有转过文字的和不是语音的省略。 */
  voiceTranscript?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 表情在微信服务器上的地址。 */
  emojiCdnUrl?: string;
  /** app 消息的 `<type>`，与解析过的消息的 `xmlType` 相同。 */
  xmlType?: string;
  /** 文件名。 */
  fileName?: string;
  /** 文件的扩展名，不带点。 */
  fileExt?: string;
  /** 文件的 MD5。 */
  fileMd5?: string;
  /** 文件大小，单位为字节。 */
  fileSize?: number;
  /** 位置的纬度。 */
  locationLat?: number;
  /** 位置的经度。 */
  locationLng?: number;
  /** 位置的地点名称（`poiname`）。 */
  locationPoiname?: string;
  /** 位置的标签（`label`），即微信显示的地址。 */
  locationLabel?: string;
  /**
   * app 消息的种类（`link`、`file`、`music` 等），与导出的种类相同；不是 app 消息的消息（包括图片、语音、视频、
   * 表情和位置）省略。
   */
  appMsgKind?: string;
}

/**
 * `chat contacts --parsed` 中的一个联系人：最近聊过的在前，其余按名字排列。列表不含账号自己。
 *
 * 文字字段为空时省略。
 */
export interface Contact {
  /** 联系人的 wxid；群聊为 `…@chatroom`，公众号为 `gh_…`。 */
  username: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 账号所有者给对方的备注。 */
  remark?: string;
  /** 对方自己设的昵称。 */
  nickname?: string;
  /** 微信号。 */
  alias?: string;
  /** 联系人所在标签的名称。 */
  labels?: string[];
  /** 个性签名。 */
  detailDescription?: string;
  /** 对方填写的地区。 */
  region?: string;
  /** 联系人的种类。 */
  type: ContactKind;
  /** 头像的地址：大头像，没有时为小头像。 */
  avatarUrl?: string;
}

/** `chat contacts --parsed` 中联系人的种类。 */
export type ContactKind = "friend" | "group" | "official" | "former_friend";

/** `chat resources` 的一页。 */
export interface ResourcePage {
  /** 这一页的消息。 */
  items: Resource[];
  /** 这一页之后是否还有消息。 */
  hasMore: boolean;
  /** 最后一项的 `_cursor`，作为 `before` 传入就能读下一页；最后一页为 `null`。 */
  nextCursor: string | null;
}

/** `chat resources` 中的一条消息，从新到旧排列。 */
export interface Resource {
  /** 本地 ID，只在所在分片中唯一；与 `createTime` 一起是 `chat message` 查找消息所用的键。 */
  localId: number;
  /** 服务器 ID 的十进制字符串（可能超过 2^53）；消息没有服务器 ID 时为 `"0"`。 */
  serverId: string;
  /** 发送时间。 */
  createTime: number;
  /** 消息类型，与解析过的消息的 `localType` 相同。 */
  localType: number;
  /** 账号所有者发的为 1，否则为 0。 */
  isSend: number;
  /**
   * 发送者，与导出相同：系统消息和拍一拍中，撤回提示为撤回者，其他为会话；其余消息中，账号自己发的为账号，
   * 其他为行中的发送者，没有时为会话。
   */
  senderUsername: string;
  /** 微信保存的消息内容（常为 XML）。 */
  content: string;
  /** 消息的文字，写法与导出相同；没有文字时为 `null`。 */
  text: string | null;
  /** 图片的 MD5，与解析过的消息的 `imageMd5` 相同。 */
  imageMd5?: string;
  /** 图片的 `.dat` 文件名，与解析过的消息的 `imageDatName` 相同。 */
  imageDatName?: string;
  /** 视频的 MD5，视频文件以它命名，与解析过的消息的 `videoMd5` 相同。 */
  videoMd5?: string;
  /** 语音的时长，四舍五入到秒，与解析过的消息的 `voiceDurationSeconds` 相同；没有写明时长的和不是语音的省略。 */
  voiceDurationSeconds?: number;
  /** 语音在微信里「转文字」转出的文字，与解析过的消息的 `voiceTranscript` 相同；没有转过文字的和不是语音的省略。 */
  voiceTranscript?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 表情在微信服务器上的地址。 */
  emojiCdnUrl?: string;
  /** app 消息的 `<type>`，与解析过的消息的 `xmlType` 相同。 */
  xmlType?: string;
  /** 文件名。 */
  fileName?: string;
  /** 文件的扩展名，不带点。 */
  fileExt?: string;
  /** 文件的 MD5。 */
  fileMd5?: string;
  /** 文件大小，单位为字节。 */
  fileSize?: number;
  /** 位置的纬度。 */
  locationLat?: number;
  /** 位置的经度。 */
  locationLng?: number;
  /** 位置的地点名称（`poiname`）。 */
  locationPoiname?: string;
  /** 位置的标签（`label`），即微信显示的地址。 */
  locationLabel?: string;
  /**
   * app 消息的种类（`link`、`file`、`music` 等），与导出的种类相同；不是 app 消息的消息（包括图片、语音、视频、
   * 表情和位置）省略。
   */
  appMsgKind?: string;
  /** 消息在这个列表中（而不是在它的会话中）的位置：作为 `before` 传入时从它之后接着读。 */
  _cursor: string;
  /** 会话的显示名，与会话列表相同。 */
  sessionDisplayName: string;
  /** 会话的用户名。 */
  sessionId: string;
  /** 消息中的资源种类。 */
  resourceType: ResourceKind;
}

/** `chat resources` 中一条消息的资源种类。 */
export type ResourceKind = "image" | "video" | "voice" | "file";

/** 会话是否折叠、免打扰和置顶（`chat statuses` 为请求的每个用户名回答一个）。 */
export interface ChatStatus {
  /** 是否折叠进了微信的「折叠的聊天」。 */
  isFolded: boolean;
  /** 是否设了消息免打扰。 */
  isMuted: boolean;
  /** 是否在微信的会话列表中置顶（#885）。 */
  isPinned: boolean;
}

/** 每类联系人各有多少（`chat tab-counts`），按联系人列表的各个标签页计数，不含账号自己。 */
export interface TabCounts {
  /** 好友。 */
  private: number;
  /** 群聊。 */
  group: number;
  /** 公众号。 */
  official: number;
  /** 曾经的好友。 */
  former_friend: number;
}

/** 会话有消息的日期（`chat dates`），写成服务端所在时区的 `YYYY-MM-DD`，从早到晚。 */
export interface SessionDates {
  /** 会话的用户名。 */
  sessionId: string;
  /** 这些日期。 */
  dates: string[];
}

/** 会话在每个有消息的日期的消息数（`chat date-counts`），以 `YYYY-MM-DD` 为键。 */
export interface SessionDateCounts {
  /** 会话的用户名。 */
  sessionId: string;
  /** 每天的消息数，日期按服务端所在的时区。 */
  counts: Record<string, number>;
}

/** 会话的详情（`chat detail`）：对方是谁，以及消息存放在哪里。 */
export interface SessionDetail {
  /** 会话的用户名。 */
  wxid: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 账号所有者给对方的备注。 */
  remark?: string;
  /** 对方自己设的昵称，群聊为群名。 */
  nickName?: string;
  /** 微信号。 */
  alias?: string;
  /** 头像的地址（`http` 地址或 `data:` URL）；没有时省略。 */
  avatarUrl?: string;
  /** 会话的消息数。 */
  messageCount: number;
  /** 第一条消息的时间；没有消息或消息没有时间时为 `null`。 */
  firstMessageTime: number | null;
  /** 最后一条消息的时间；没有消息或消息没有时间时为 `null`。 */
  latestMessageTime: number | null;
  /** 存放这个会话的消息的表。 */
  messageTables: MessageTable[];
}

/** 微信中存放一个会话的消息的一张表。 */
export interface MessageTable {
  /** 数据库的文件名，如 `message_0.db`。 */
  dbName: string;
  /** 表名，`Msg_<用户名的 MD5>`。 */
  tableName: string;
  /** 表中的消息数。 */
  count: number;
}

/** 会话的对方是谁、有多少条消息（`chat detail --fast`）。 */
export interface SessionFacts {
  /** 会话的用户名。 */
  wxid: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 账号所有者给对方的备注。 */
  remark?: string;
  /** 对方自己设的昵称，群聊为群名。 */
  nickName?: string;
  /** 微信号。 */
  alias?: string;
  /** 头像的地址（`http` 地址或 `data:` URL）；没有时省略。 */
  avatarUrl?: string;
  /** 会话的消息数。 */
  messageCount: number;
}

/** 会话的消息存放在哪里（`chat detail --extra`，以及不带 `fast` 的 `chat detail`）。 */
export interface SessionTables {
  /** 第一条消息的时间；没有消息或消息没有时间时为 `null`。 */
  firstMessageTime: number | null;
  /** 最后一条消息的时间；没有消息或消息没有时间时为 `null`。 */
  latestMessageTime: number | null;
  /** 存放这个会话的消息的表。 */
  messageTables: MessageTable[];
}

/** 消息中的图片有哪些版本在本机上（`chat image-info`），以及消息给出的大小。 */
export interface ImageInfo {
  /** 是否有缩略图，即聊天窗口中显示的那张。 */
  thumb: boolean;
  /** 是否有点开时显示的图片。 */
  normal: boolean;
  /** 是否有原图：在微信中点「查看原图」下载后才有。 */
  hd: boolean;
  /** 图片的字节数：消息中写的 `length`，没有时为本机文件的大小；都没有时为 `null`。 */
  normalBytes: number | null;
  /** 原图的字节数：消息中写的 `hdlength`（原图还没下载时也有），没有时为本机原图文件的大小；都没有时为 `null`。 */
  hdBytes: number | null;
}

/** `group list` 中的一个群聊，成员多的在前。 */
export interface GroupChat {
  /** 群的 ID，`…@chatroom`。 */
  username: string;
  /** 群的备注，没有时依次用群名和群的 ID。 */
  displayName: string;
  /** 成员数。 */
  memberCount: number;
  /** 群头像的地址；没有时省略。 */
  avatarUrl?: string;
}

/** 群的成员（`group members`）：群主在前，其次是好友，再按发的消息数从多到少，最后按名字排列。 */
export interface GroupMembers {
  /** 群的 ID，`…@chatroom`。 */
  chatroomId: string;
  /** 成员数。 */
  count: number;
  /** 生成成员面板的时间，Unix 毫秒。 */
  updatedAt: number;
  /** 这些成员。 */
  members: GroupMember[];
}

/** 群成员面板中的一个成员。 */
export interface GroupMember {
  /** 成员的 wxid。 */
  username: string;
  /** 成员在账号中的显示名：备注，没有时依次用昵称、微信号和用户名本身（群昵称见 `groupNickname`）。 */
  displayName: string;
  /** 联系人中的昵称；不在联系人中时为空。 */
  nickname: string;
  /** 联系人中的微信号；不在联系人中或没有设置时为空。 */
  alias: string;
  /** 账号所有者给对方的备注；不在联系人中或没有备注时为空。 */
  remark: string;
  /** 对方在这个群里给自己起的群昵称；没有时为空。 */
  groupNickname: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 是否为群主。 */
  isOwner: boolean;
  /** 是否为账号所有者的好友。 */
  isFriend: boolean;
  /** 在群里发的消息数；不带 `counts=true` 时为 0。 */
  messageCount: number;
}

/** 群里谁发了多少条消息（`group ranking`），多的在前。 */
export interface GroupRank {
  /** 成员。 */
  member: RankedMember;
  /** 在请求的时间范围内发的消息数。 */
  messageCount: number;
}

/** 排行中的一个成员。 */
export interface RankedMember {
  /** 成员的 wxid。 */
  username: string;
  /** 成员在账号中的显示名：备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
}

/** 群在一天中每个小时的消息数（`group hours`）。 */
export interface GroupHours {
  /** 按小时计数，键为 `"0"` 到 `"23"`，按服务端所在的时区。 */
  hourlyDistribution: Record<string, number>;
}

/** 群里各种消息的数量（`group media`），多的在前。 */
export interface GroupMedia {
  /** 各种消息，多的在前；没有消息的种类不列出。 */
  typeCounts: MediaCount[];
  /** 计入的全部消息数。 */
  total: number;
}

/** 一种消息及其数量。 */
export interface MediaCount {
  /** 消息类型：文本 1、图片 3、语音 34、视频 43、表情 47、链接和文件 49；其余类型合在一起为 -1。 */
  type: number;
  /** 种类的中文名，如「文本」「其他」。 */
  name: string;
  /** 这种消息的数量。 */
  count: number;
}

/** 群里一个成员发的消息（`group member`）。 */
export interface MemberAnalytics {
  /** 各类消息的数量。 */
  statistics: MemberStatistics;
  /** 按小时计数，键为 `"0"` 到 `"23"`，按服务端所在的时区。 */
  timeDistribution: Record<string, number>;
  /** 说得最多的话，多的在前，最多 10 条。 */
  commonPhrases: PhraseCount[];
  /** 文字中的微信表情（`[微笑]` 之类），用得多的在前，最多 10 个。 */
  commonEmojis: EmojiCount[];
}

/** 一个成员各类消息的数量。 */
export interface MemberStatistics {
  /** 全部消息数。 */
  totalMessages: number;
  /** 文字消息数，包括引用。 */
  textMessages: number;
  /** 图片数。 */
  imageMessages: number;
  /** 语音消息数。 */
  voiceMessages: number;
  /** 视频数。 */
  videoMessages: number;
  /** 表情数。 */
  emojiMessages: number;
  /** 其他各种消息的数量。 */
  otherMessages: number;
  /** 第一条消息的时间；没有发过时为 `null`。 */
  firstMessageTime: number | null;
  /** 最后一条消息的时间；没有发过时为 `null`。 */
  lastMessageTime: number | null;
  /** 发过消息的天数，按服务端所在的时区。 */
  activeDays: number;
  /** 按消息类型（与 `localType` 相同）计数。 */
  messageTypeCounts: Record<string, number>;
}

/** 一句话和它被说了几次。 */
export interface PhraseCount {
  /** 一条完整的文字消息（不超过 20 个字符），按完全相同计数。 */
  phrase: string;
  /** 发了几次。 */
  count: number;
}

/** 一个表情和它被发了几次。 */
export interface EmojiCount {
  /** 表情在文字中的写法，如 `[微笑]`。 */
  emoji: string;
  /** 用了几次。 */
  count: number;
}

/** 一个成员在群里的消息中的一页（`group member-messages`），从新到旧。 */
export interface MemberMessages {
  /** 这一页的消息。 */
  messages: ChatMessage[];
  /** 这一页之后是否还有消息。 */
  hasMore: boolean;
  /** 作为 `cursor` 传入就能读下一页。 */
  nextCursor: number;
}

/**
 * 聊天窗口显示的一条消息（`chat messages --parsed` 和其他解析过的读取，#399）。
 *
 * 其中有从行中解析出的文字，以及媒体、链接、卡片等的标识。消息没有的可选字段不输出；时间都是 Unix 秒。
 */
export interface ChatMessage {
  /** 本地 ID，即消息在所在分片的会话表中的行号；与 `createTime` 一起是 `chat message` 的键。 */
  localId: number;
  /** 十进制的服务器 ID：可能超过 2^53，所以是字符串。 */
  serverId: string;
  /** 消息类型（1 文本、3 图片、34 语音、43 视频、47 表情、49 app 消息、10000 系统消息等）。 */
  localType: number;
  /** 发送时间。 */
  createTime: number;
  /** 消息在聊天窗口中的排序位置，通常是毫秒的发送时间加一个计数；微信没有保存时是毫秒的发送时间。 */
  sortSeq: number;
  /** 账号自己发的为 1，收到的为 0。 */
  isSend: number;
  /** 发送者：取行的发送者列，没有时取内容开头的 `<发送者>:`；都没有时为 null。 */
  senderUsername: string | null;
  /** 聊天窗口显示的文字。 */
  parsedContent: string;
  /** 微信保存的消息原文（常是 XML）。 */
  rawContent: string;
  /** 表情在微信服务器上的地址。 */
  emojiCdnUrl?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 回复所引用的内容，与导出写的预览相同：回复，以及回复某条消息的图片、语音、视频、表情和位置都有这一项。 */
  quotedContent?: string;
  /** 被引用的人的名字。 */
  quotedSender?: string;
  /** 图片的 MD5（小写），取自它的 XML。 */
  imageMd5?: string;
  /** 图片的 `.dat` 文件名，取自行的 `packed_info` 或 XML。 */
  imageDatName?: string;
  /** 视频的 MD5（小写），视频文件以它命名。 */
  videoMd5?: string;
  /** 语音的时长，四舍五入到秒。 */
  voiceDurationSeconds?: number;
  /** 语音在微信里「转文字」转出的文字，取自行的 `packed_info_data`；只有在微信里转过文字的语音才有（#1714）。 */
  voiceTranscript?: string;
  /** 图片在微信服务器上的 AES 密钥（`<img aeskey>`）。 */
  aesKey?: string;
  /** 图片的加密版本（`<img encryver>`）。 */
  encrypVer?: number;
  /** 图片或表情的缩略图在微信服务器上的地址。 */
  cdnThumbUrl?: string;
  /** 名片分享的用户名。 */
  cardUsername?: string;
  /** 名片上显示的昵称。 */
  cardNickname?: string;
  /** 名片头像的地址。 */
  cardAvatarUrl?: string;
  /** 位置的纬度。 */
  locationLat?: number;
  /** 位置的经度。 */
  locationLng?: number;
  /** 位置的地点名称（`poiname`）。 */
  locationPoiname?: string;
  /** 位置的标签（`label`），即微信显示的地址。 */
  locationLabel?: string;
  /**
   * `<appmsg>` 的 `<type>`：`5` 链接，`6` 文件，`19` 聊天记录，`33`、`36` 小程序，`57` 引用，`2000` 转账，
   * `2001` 红包等。
   */
  xmlType?: string;
  /** 标题：链接或小程序的标题、文件名、转账的备注（没有备注时为金额）。 */
  linkTitle?: string;
  /** 点开时打开的地址。 */
  linkUrl?: string;
  /** 缩略图的地址。 */
  linkThumb?: string;
  /**
   * 种类：`link`、`official-link`、`file`、`music`、`location`、`location-share`、`miniapp`、`chat-record`、
   * `transfer`、`red-packet`、`gift`、`finder`、`quote`、`announcement`、`solitaire` 或 `card`。
   */
  appMsgKind?: string;
  /**
   * 内容说明它是系统消息（包括拍一拍）、类型却不是系统消息的消息为 `true`，其他消息省略；
   * 类型是系统消息的看 `localType`（低 32 位为 10000 或 10002）。
   */
  isSystem?: boolean;
  /** 描述（`<des>`）；视频号没有时为视频号内容的描述。 */
  appMsgDesc?: string;
  /** 发出它的应用的名称（`<appname>`）。 */
  appMsgAppName?: string;
  /** 来源的名称（`<sourcename>`，没有时为 `<sourcedisplayname>`），如公众号、小程序的名称。 */
  appMsgSourceName?: string;
  /** 来源账号的用户名（`<sourceusername>`）。 */
  appMsgSourceUsername?: string;
  /** 缩略图或封面的地址。 */
  appMsgThumbUrl?: string;
  /** 歌曲的地址（`<musicurl>`、`<playurl>`）。 */
  appMsgMusicUrl?: string;
  /** 数据的地址（`<dataurl>`、`<lowurl>`）。 */
  appMsgDataUrl?: string;
  /** 消息自己的 XML 中写的地点（`<location>` 的 `label` 或 `poiname`）。 */
  appMsgLocationLabel?: string;
  /** 视频号账号的名称。 */
  finderNickname?: string;
  /** 视频号账号的用户名。 */
  finderUsername?: string;
  /** 视频号视频的封面。 */
  finderCoverUrl?: string;
  /** 视频号账号头像的地址。 */
  finderAvatar?: string;
  /** 视频号视频的时长，单位为秒。 */
  finderDuration?: number;
  /** 歌曲的专辑封面。 */
  musicAlbumUrl?: string;
  /** 歌曲的播放地址：依次取 `<musicurl>`、`<playurl>`、`<dataurl>`、`<lowurl>`、`<url>`。 */
  musicUrl?: string;
  /** 礼物的图片。 */
  giftImageUrl?: string;
  /** 礼物的祝福语。 */
  giftWish?: string;
  /** 礼物的价格，即消息中写的原文。 */
  giftPrice?: string;
  /** 文件名。 */
  fileName?: string;
  /** 文件大小，单位为字节。 */
  fileSize?: number;
  /** 文件的扩展名，不带点。 */
  fileExt?: string;
  /** 文件的 MD5，小写。 */
  fileMd5?: string;
  /** 转账的付款方。 */
  transferPayerUsername?: string;
  /** 转账的收款方。 */
  transferReceiverUsername?: string;
  /** 聊天记录的标题；没有时为「聊天记录」。 */
  chatRecordTitle?: string;
  /** 消息的键：同一条消息在每台机器上的键都相同。键的内容不透明，只用来比较。 */
  messageKey: string;
}

/** 排除名单以外的全部私聊合在一起的统计（`analytics overall`）。 */
export interface OverallStatistics {
  /** 全部消息数。 */
  totalMessages: number;
  /** 文字消息数，包括引用。 */
  textMessages: number;
  /** 图片数。 */
  imageMessages: number;
  /** 语音消息数。 */
  voiceMessages: number;
  /** 视频数。 */
  videoMessages: number;
  /** 表情数。 */
  emojiMessages: number;
  /** 其他各种消息的数量。 */
  otherMessages: number;
  /** 账号所有者发出的消息数。 */
  sentMessages: number;
  /** 账号所有者收到的消息数。 */
  receivedMessages: number;
  /** 第一条消息的时间；没有消息时为 `null`。 */
  firstMessageTime: number | null;
  /** 最后一条消息的时间；没有消息时为 `null`。 */
  lastMessageTime: number | null;
  /** 有消息的天数。 */
  activeDays: number;
  /** 按消息类型（与 `localType` 相同）计数。 */
  messageTypeCounts: Record<string, number>;
}

/** `analytics rankings` 中的一个私聊，消息最多的在前；不含排除名单中的人。 */
export interface ContactRank {
  /** 对方的 wxid。 */
  username: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 对方设置的微信号；没有时，用户名不以 `wxid_` 开头则为用户名，否则为空。 */
  wechatId: string;
  /** 请求的时间范围内这个私聊的消息数。 */
  messageCount: number;
  /** 其中账号所有者发出的消息数。 */
  sentCount: number;
  /** 其中账号所有者收到的消息数。 */
  receivedCount: number;
  /** 最后一条消息的时间；没有消息时为 `null`。 */
  lastMessageTime: number | null;
}

/** 排除名单以外的私聊的消息在什么时候发出（`analytics time`），按服务端所在的时区。 */
export interface TimeDistribution {
  /** 按小时计数，键为 `"0"` 到 `"23"`。 */
  hourlyDistribution: Record<string, number>;
  /** 按星期计数，键为 `"1"`（星期一）到 `"7"`（星期日）。 */
  weekdayDistribution: Record<string, number>;
  /** 按月份计数，键为 `YYYY-MM`。 */
  monthlyDistribution: Record<string, number>;
}

/** 可以从统计中排除的人（`analytics exclude-candidates`）：各个私聊的对方，以及已经排除的人。 */
export interface ExcludeCandidate {
  /** 对方的 wxid。 */
  username: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 写法与 `analytics rankings` 的 `wechatId` 相同。 */
  wechatId: string;
}

/** 朋友圈动态的一页（`sns timeline`），从新到旧。 */
export interface SnsTimeline {
  /** 这一页的动态。 */
  timeline: SnsPost[];
}

/** 一条朋友圈动态。 */
export interface SnsPost {
  /** 微信给动态的 ID；XML 中没有时为 `tid`。 */
  id: string;
  /** 这一行在微信的表中的 ID，写成十进制。 */
  tid: string;
  /** 发布者的 wxid。 */
  username: string;
  /** 发布者在账号中的显示名：备注，没有时依次用昵称、微信号和用户名本身。 */
  nickname: string;
  /** 发布的时间；动态中没有写时为 0。 */
  createTime: number;
  /** 动态的文字。 */
  contentDesc: string;
  /** 微信的动态类型：1 为图片，15 为视频，其他为链接等；XML 中没有时为 1。 */
  type: number;
  /** 微信保存的动态 XML。 */
  rawXml: string;
  /** 动态中的图片或视频。 */
  media: SnsMedia[];
  /** 点赞者的昵称。 */
  likes: string[];
  /** 评论，按动态 XML 中的顺序。 */
  comments: SnsComment[];
  /** 动态视频的密钥（`<enc key>`），也能解开视频的封面。 */
  videoKey?: string;
  /** 发布者头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 发布的地点；动态中没有写时省略。 */
  location?: SnsLocation;
}

/** 动态中的一张图片或一段视频：微信服务器上的地址，由 `sns media` 用 `key` 取回并解密。 */
export interface SnsMedia {
  /**
   * 完整的图片或视频：微信服务器的地址，改用 https 并带上 `token`；带 `with-media` 时为 `resolvedUrl`，
   * 没有时仍为微信的地址。
   */
  url: string;
  /** 缩略图，写法同 `url`。 */
  thumb: string;
  /** 动态中写的文件 MD5。 */
  md5?: string;
  /** 微信服务器要求的访问令牌。 */
  token?: string;
  /** 解密文件的密钥，传给 `sns media`；视频优先用动态的视频密钥（#202）。 */
  key?: string;
  /** 动态给文件写的 `enc_idx` 属性。 */
  encIdx?: string;
  /** 带 `with-media` 时：完整的图片或视频在微信服务器上的地址。 */
  rawUrl?: string;
  /** 带 `with-media` 时：缩略图在微信服务器上的地址。 */
  rawThumb?: string;
  /** 带 `with-media` 时：取回并解密的文件，写成 data URL；取不到时为 `proxyUrl`。 */
  resolvedUrl?: string;
  /** 带 `with-media` 时：缩略图，写法同 `resolvedUrl`。 */
  resolvedThumbUrl?: string;
  /** 带 `with-media` 时：`weflow serve` 上取回并解密这个文件的路由（`/api/sns/media`）。 */
  proxyUrl?: string;
  /** 带 `with-media` 时：取回并解密缩略图的路由。 */
  proxyThumbUrl?: string;
  /** 实况照片中动的部分。 */
  livePhoto?: SnsLivePhoto;
}

/** 实况照片中的视频。 */
export interface SnsLivePhoto {
  /** 视频，写法同图片的 `url`。 */
  url: string;
  /** 视频的缩略图，写法同图片的 `thumb`。 */
  thumb: string;
  /** 微信服务器要求的访问令牌。 */
  token?: string;
  /** 解密视频的密钥：动态的视频密钥，没有时依次为它自己的密钥和图片的密钥。 */
  key?: string;
  /** 动态中写的视频 MD5。 */
  md5?: string;
  /** 动态给视频写的 `enc_idx` 属性。 */
  encIdx?: string;
  /** 带 `with-media` 时：同图片的 `rawUrl`。 */
  rawUrl?: string;
  /** 带 `with-media` 时：同图片的 `rawThumb`。 */
  rawThumb?: string;
  /** 带 `with-media` 时：同图片的 `resolvedUrl`。 */
  resolvedUrl?: string;
  /** 带 `with-media` 时：同图片的 `resolvedThumbUrl`。 */
  resolvedThumbUrl?: string;
  /** 带 `with-media` 时：同图片的 `proxyUrl`。 */
  proxyUrl?: string;
  /** 带 `with-media` 时：同图片的 `proxyThumbUrl`。 */
  proxyThumbUrl?: string;
}

/** 动态下的一条评论。 */
export interface SnsComment {
  /** 微信给评论的 ID；动态中没有时为生成的 `cmt_…`。 */
  id: string;
  /** 评论者的昵称。 */
  nickname: string;
  /** 评论者的 wxid；动态中没有写时省略。 */
  username?: string;
  /** 评论的文字；只有表情的评论为空。 */
  content: string;
  /** 所回复的评论；没有时为空。 */
  refCommentId: string;
  /** 所回复的人的 wxid；不是回复，或动态中没有写时省略。 */
  refUsername?: string;
  /** 所回复的人的昵称：动态中写的，没有时按 `refUsername` 从同一条动态的评论中找；找不到时省略。 */
  refNickname?: string;
  /** 评论中的表情；没有时省略。 */
  emojis?: SnsEmoji[];
}

/** 评论中的一个表情。 */
export interface SnsEmoji {
  /** 不加密的地址；只有 `encryptUrl` 时为空。 */
  url: string;
  /** 表情的 MD5；评论中没有写时为空。 */
  md5: string;
  /** 宽度，单位为像素；评论中没有写时为 `null`。 */
  width: number | null;
  /** 高度，单位为像素；评论中没有写时为 `null`。 */
  height: number | null;
  /** 加密文件的地址；没有时省略。 */
  encryptUrl?: string;
  /** `encryptUrl` 的 AES 密钥；没有时省略。 */
  aesKey?: string;
}

/** 发布动态的地点，动态中写了多少就有多少。 */
export interface SnsLocation {
  /** 纬度，单位为度，按动态中写的数字。 */
  latitude?: number;
  /** 经度，单位为度，按动态中写的数字。 */
  longitude?: number;
  /** 城市。 */
  city?: string;
  /** 国家。 */
  country?: string;
  /** 地点的名称。 */
  poiName?: string;
  /** 地点的地址。 */
  poiAddress?: string;
  /** 地址的名称（`poiAddressName`）。 */
  poiAddressName?: string;
  /** 动态为这个地点显示的标签。 */
  label?: string;
}

/** 在朋友圈发过动态的人（`sns users`），最近发的在前。 */
export interface SnsUsers {
  /** 他们的 wxid。 */
  usernames: string[];
}

/** 朋友圈有多少条动态（`sns stats`）。 */
export interface SnsStats {
  /** 本机保存的动态数。 */
  totalPosts: number;
  /** 发了这些动态的人数。 */
  totalFriends: number;
  /** 其中账号自己的动态数；不知道账号的 wxid 时为 `null`。 */
  myPosts: number | null;
}

/** 一个人有多少条朋友圈动态（`sns post-counts --user`）。 */
export interface UserPosts {
  /** 这个人的 wxid。 */
  username: string;
  /** 本机保存的这个人的动态数。 */
  totalPosts: number;
}

/** 私聊中有消息的年份（`report annual years`），最近的在前。 */
export interface ReportYears {
  /** 这些年份，按服务端所在的时区。 */
  years: number[];
  /**
   * 找出年份的方式：`native`（只读数据库层按每条消息的时间查出）、`table-scan`（各表的时间范围）或
   * `edge-scan`（各私聊的第一条和最后一条消息）。
   */
  strategy: string;
}

/** 年度报告（`report annual generate`），统计一年或所有年份的私聊。 */
export interface AnnualReport {
  /** 报告的年份；所有年份时为 0。 */
  year: number;
  /** 私聊的消息数。 */
  totalMessages: number;
  /** 有消息的私聊数。 */
  totalFriends: number;
  /** 消息最多的三个私聊。 */
  coreFriends: CoreFriend[];
  /** 1 到 12 月每个月消息最多的好友。 */
  monthlyTopFriends: MonthlyTopFriend[];
  /** 消息最多的一天；没有消息时为 `null`。 */
  peakDay: PeakDay | null;
  /** 与一位好友连续聊天最多的天数；没有消息时为 `null`。 */
  longestStreak: LongestStreak | null;
  /** 按星期和小时的消息数。 */
  activityHeatmap: ActivityHeatmap;
  /** 0:00 到 6:00 之间消息最多的好友；这段时间没有消息时为 `null`。 */
  midnightKing: MidnightKing | null;
  /** 账号所有者头像的地址；没有时省略。 */
  selfAvatarUrl?: string;
  /** 双方来往最均衡的好友；没有一位好友双方各发了 50 条以上时为 `null`。 */
  mutualFriend: MutualFriend | null;
  /** 一轮轮聊天由谁开始；没有聊天时为 `null`。 */
  socialInitiative: SocialInitiative | null;
  /** 账号所有者回复的速度；没有一个私聊有 10 次以上回复时为 `null`。 */
  responseSpeed: ResponseSpeed | null;
  /** 账号所有者说过至少 2 次的常用语，说得多的在前。 */
  topPhrases: PhraseCount[];
  /** 账号所有者的朋友圈；读不了朋友圈时省略。 */
  snsStats?: AnnualSnsStats;
  /** 前一段时间聊得多、后来很少联系的好友；没有符合条件的好友时为 `null`。 */
  lostFriend: LostFriend | null;
}

/** 消息最多的三个私聊之一。 */
export interface CoreFriend {
  /** 好友的 wxid。 */
  username: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 这个私聊的消息数。 */
  messageCount: number;
  /** 其中账号所有者发出的消息数。 */
  sentCount: number;
  /** 其中账号所有者收到的消息数。 */
  receivedCount: number;
}

/** 一个月中消息最多的好友。 */
export interface MonthlyTopFriend {
  /** 月份，1 到 12。 */
  month: number;
  /** 好友的名字；没有消息的月份为「暂无」。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 这个月与好友的消息数；没有消息的月份为 0。 */
  messageCount: number;
}

/** 消息最多的一天，以及这天消息最多的好友。 */
export interface PeakDay {
  /** 日期，`YYYY-MM-DD`。 */
  date: string;
  /** 这天的消息数。 */
  messageCount: number;
  /** 这天消息最多的好友的名字；读不出时为空。 */
  topFriend: string;
  /** 这天与那位好友的消息数。 */
  topFriendCount: number;
}

/** 与一位好友连续聊天最多的天数。 */
export interface LongestStreak {
  /** 好友的名字。 */
  friendName: string;
  /** 连续的天数。 */
  days: number;
  /** 第一天，`YYYY-MM-DD`。 */
  startDate: string;
  /** 最后一天，`YYYY-MM-DD`。 */
  endDate: string;
}

/** 按星期和小时的消息数。 */
export interface ActivityHeatmap {
  /** 七行，星期一在前，每行 24 个小时。 */
  data: number[][];
}

/** 0:00 到 6:00 之间消息最多的好友。 */
export interface MidnightKing {
  /** 好友的名字。 */
  displayName: string;
  /** 0:00 到 6:00 之间与这位好友的消息数。 */
  count: number;
  /** 占 0:00 到 6:00 之间全部消息的百分比，保留一位小数。 */
  percentage: number;
}

/** 发出和收到的消息各有 50 条以上、两者最接近相等的好友。 */
export interface MutualFriend {
  /** 好友的名字。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 账号所有者发给对方的消息数。 */
  sentCount: number;
  /** 对方发给账号所有者的消息数。 */
  receivedCount: number;
  /** 发出数除以收到数，保留两位小数。 */
  ratio: number;
}

/**
 * 由账号所有者或对方开始的一轮轮聊天。
 *
 * 静默超过 1 小时后的第一条消息开始新的一轮。
 */
export interface SocialInitiative {
  /** 账号所有者开始的轮数。 */
  initiatedChats: number;
  /** 对方开始的轮数。 */
  receivedChats: number;
  /** 账号所有者开始的比例，百分数，保留一位小数。 */
  initiativeRate: number;
  /** 账号所有者主动开始聊天最多的好友；一轮都没有时省略。 */
  topInitiatedFriend?: string;
  /** 与那位好友主动开始的轮数；一轮都没有时省略。 */
  topInitiatedCount?: number;
}

/**
 * 账号所有者回复的速度，单位为秒。
 *
 * 回复是同一轮聊天中对方消息之后账号所有者的消息，间隔在一天之内；只计入回复至少 10 次的私聊。
 */
export interface ResponseSpeed {
  /** 全部回复的平均时间。 */
  avgResponseTime: number;
  /** 平均回复最快的好友的名字。 */
  fastestFriend: string;
  /** 对那位好友的平均回复时间。 */
  fastestTime: number;
}

/** 年度报告中账号所有者的朋友圈。 */
export interface AnnualSnsStats {
  /** 账号所有者的动态数。 */
  totalPosts: number;
  /** 按微信的动态类型计数；没有时省略。 */
  typeCounts?: Record<string, number>;
  /** 给账号所有者的动态点赞最多的好友。 */
  topLikers: FriendCount[];
  /** 账号所有者点赞最多的好友。 */
  topLiked: FriendCount[];
}

/** 一位好友和一个计数。 */
export interface FriendCount {
  /** 好友的 wxid。 */
  username: string;
  /** 点赞的次数。 */
  count: number;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
}

/**
 * 前一段时间比后一段聊得多得多的好友。
 *
 * 前一段超过 80 条消息（所有年份时超过 100 条），并且是后一段的 5 倍以上。
 * 所有年份时前后两段以最早和最晚一天的中点分开；今年为过去 12 个月的前 6 个月和后 6 个月；往年为上半年和下半年。
 */
export interface LostFriend {
  /** 好友的 wxid。 */
  username: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  displayName: string;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 前一段的消息数。 */
  earlyCount: number;
  /** 后一段的消息数。 */
  lateCount: number;
  /** 报告对前一段的说法：所有年份为「这段时间以来」，今年为「去年的这个时候」，往年为「<年份>年上半年」。 */
  periodDesc: string;
}

/** 双人报告（`report dual generate`）：账号所有者和一位好友，统计一年或所有年份。 */
export interface DualReport {
  /** 报告的年份；所有年份时为 0。 */
  year: number;
  /** 账号所有者的名字：联系人中的显示名，没有时为 wxid。 */
  selfName: string;
  /** 账号所有者头像的地址；没有时省略。 */
  selfAvatarUrl?: string;
  /** 好友的 wxid。 */
  friendUsername: string;
  /** 备注，没有时依次用昵称、微信号和用户名本身。 */
  friendName: string;
  /** 好友头像的地址；没有时省略。 */
  friendAvatarUrl?: string;
  /** 两人之间的第一条消息；没有消息时为 `null`。 */
  firstChat: DualMessage | null;
  /** 两人之间最早的几条消息，最多 10 条。 */
  firstChatMessages: DualMessage[];
  /** 这一年的第一条消息；所有年份或这一年没有消息时为 `null`。 */
  yearFirstChat: YearFirstChat | null;
  /** 各项计数。 */
  stats: DualStats;
  /** 两人中任一方说过至少 2 次的常用语，说得多的在前；不含 `exclude-word` 给出的词。 */
  topPhrases: PhraseCount[];
  /** 至少四分之三出自账号所有者、且账号所有者说过至少 2 次的常用语，最多 20 条。 */
  myExclusivePhrases: PhraseCount[];
  /** 至少四分之三出自好友、且好友说过至少 2 次的常用语，最多 20 条。 */
  friendExclusivePhrases: PhraseCount[];
  /** 按星期和小时的消息数：七行，星期一在前，每行 24 个小时。 */
  heatmap?: number[][];
  /** 一轮轮聊天由谁开始。 */
  initiative?: DualInitiative;
  /** 账号所有者回复的速度；一次都没有回复时省略。 */
  response?: DualResponse;
  /** 按月份的消息数，键为 `YYYY-MM`。 */
  monthly?: Record<string, number>;
  /** 两人连续聊天最多的天数；没有消息时省略。 */
  streak?: DualStreak;
}

/** 双人报告中的一条消息。 */
export interface DualMessage {
  /** 微信保存的内容：文字消息为文字，其他消息为原始内容（常为 XML）。 */
  content: string;
  /** 是否为账号所有者发的。 */
  isSentByMe: boolean;
  /** 发送者；只在 `firstChat` 中、消息行写了发送者时才有。 */
  senderUsername?: string;
  /** 发送时间，Unix 毫秒。 */
  createTime: number;
  /** 发送时间，服务端所在时区的 `MM/DD HH:MM`，不含年份。 */
  createTimeStr: string;
  /** 消息类型，与解析过的消息的 `localType` 相同。 */
  localType: number;
  /** app 消息的种类，与解析过的消息的 `appMsgKind` 相同；其他消息省略。 */
  appMsgKind?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 表情的地址。 */
  emojiCdnUrl?: string;
}

/** 这一年的第一条消息，以及它之后最早的几条消息。 */
export interface YearFirstChat {
  /** 发送时间，Unix 毫秒。 */
  createTime: number;
  /** 发送时间，服务端所在时区的 `MM/DD HH:MM`，不含年份。 */
  createTimeStr: string;
  /** 微信保存的内容：文字消息为文字，其他消息为原始内容（常为 XML）。 */
  content: string;
  /** 是否为账号所有者发的。 */
  isSentByMe: boolean;
  /** 好友的名字。 */
  friendName: string;
  /** 这一年最早的几条消息，最多 10 条。 */
  firstThreeMessages: DualMessage[];
  /** 消息类型，与解析过的消息的 `localType` 相同。 */
  localType: number;
  /** app 消息的种类，与解析过的消息的 `appMsgKind` 相同；其他消息省略。 */
  appMsgKind?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 表情的地址。 */
  emojiCdnUrl?: string;
}

/** 双人报告的计数，以及双方各自发得最多的表情。 */
export interface DualStats {
  /** 两人之间的全部消息数。 */
  totalMessages: number;
  /** 文字消息的字数。 */
  totalWords: number;
  /** 图片数。 */
  imageCount: number;
  /** 语音消息数。 */
  voiceCount: number;
  /** 表情数。 */
  emojiCount: number;
  /** 账号所有者发得最多的表情的 MD5；一个都没发时省略。 */
  myTopEmojiMd5?: string;
  /** 这个表情的地址；消息和表情数据库中都没有时省略。 */
  myTopEmojiUrl?: string;
  /** 好友发得最多的表情的 MD5；一个都没发时省略。 */
  friendTopEmojiMd5?: string;
  /** 这个表情的地址；消息和表情数据库中都没有时省略。 */
  friendTopEmojiUrl?: string;
  /** 账号所有者发这个表情的次数；一个都没发时省略。 */
  myTopEmojiCount?: number;
  /** 好友发那个表情的次数；一个都没发时省略。 */
  friendTopEmojiCount?: number;
}

/**
 * 由账号所有者或好友开始的一轮轮聊天。
 *
 * 静默超过 1 小时后的第一条消息开始新的一轮。
 */
export interface DualInitiative {
  /** 账号所有者开始的轮数。 */
  initiated: number;
  /** 好友开始的轮数。 */
  received: number;
}

/**
 * 账号所有者回复好友的速度，单位为秒。
 *
 * 回复是同一轮聊天中好友消息之后账号所有者的消息，间隔在一天之内。
 */
export interface DualResponse {
  /** 平均时间，取整。 */
  avg: number;
  /** 最快的一次。 */
  fastest: number;
  /** 最慢的一次。 */
  slowest: number;
  /** 计入的回复次数。 */
  count: number;
}

/** 两人连续聊天最多的天数。 */
export interface DualStreak {
  /** 连续的天数。 */
  days: number;
  /** 第一天，`YYYY-MM-DD`。 */
  startDate: string;
  /** 最后一天，`YYYY-MM-DD`。 */
  endDate: string;
}

/** 一个公众号的推送（`biz messages`），从新到旧的一页。 */
export interface BizMessages {
  /** 公众号的用户名，`gh_…`。 */
  username: string;
  /** 它的推送；没有内容的消息不列出。 */
  messages: BizMessage[];
}

/** 公众号的一次推送：图文推送是头条文章和随它一起发出的其他文章，纯文字推送是它的原文。 */
export interface BizMessage {
  /** 消息的本地 ID，只在所在分片中唯一。 */
  localId: number;
  /** 发出的时间；消息行中没有时为 `null`。 */
  createTime: number | null;
  /** 纯文字推送（消息的内容不是 XML）的原文，去掉首尾的空白，这时文章的各项都为空；图文推送为空。 */
  text: string;
  /** 头条文章的标题；推送中没有时为空。 */
  title: string;
  /** 头条文章的摘要（`<des>`）。 */
  description: string;
  /** 头条文章的地址。 */
  url: string;
  /** 头条文章的封面图：`<cover>`，没有时为 `<thumburl>`。 */
  cover: string;
  /** 推送中的其他文章。 */
  contentList: BizArticle[];
}

/** 随推送一起发出的一篇文章。 */
export interface BizArticle {
  /** 标题，不会为空：没有标题的文章不列出。 */
  title: string;
  /** 文章的地址。 */
  url: string;
  /** 封面图：`<cover>`，没有时为 `<thumburl>`。 */
  cover: string;
  /** 摘要：`<summary>`，没有时为 `<digest>`。 */
  summary: string;
}

/**
 * 微信支付通知的一页（`biz pay-records`），从新到旧。
 *
 * 通知来自微信支付账号的会话，以及微信存放支付卡片的服务通知。
 */
export interface PayRecords {
  /** 这一页的通知。 */
  records: PayRecord[];
  /**
   * 这一页之后是否还有消息：这一页读满 `limit` 条消息时为 `true`。两个会话中不是微信支付通知的消息不列出，
   * 所以一页的通知可能少于 `limit` 条。
   */
  hasMore: boolean;
}

/** 一条微信支付通知。 */
export interface PayRecord {
  /** 通知的标题，如「已支付¥9.99」。 */
  title: string;
  /** 通知的各行，即微信写的原文（金额、支付方式、状态等）。 */
  description: string;
  /** 支付方式，取自卡片顶行「使用零钱支付」这样的写法（「零钱」）；卡片没有这样的顶行时为 `null`。 */
  method: string | null;
  /** 状态，即标题中金额前面的文字（「已支付¥9.99」中的「已支付」）；标题中没有金额时为 `null`。 */
  status: string | null;
  /** 收款方（`<display_name>`）；通知中没有时为服务端语言的「微信支付」（英文为 `WeChat Pay`）。 */
  merchantName: string;
  /** 收款方图标的地址；通知中没有时为空。 */
  merchantIcon: string;
  /** 通知发布的时间（`<pub_time>`），Unix 秒；通知中没有时为 0。 */
  timestamp: number;
  /** 消息的本地 ID，只在所在分片中唯一。 */
  localId: number;
  /** 收到消息的时间；消息行中没有时为 `null`。 */
  createTime: number | null;
}

/**
 * 配置中的一个档案（`config profiles`）：它的账号和设置到了哪一步，不含密钥。
 *
 * 密钥只说明设置了没有，只有空白的值算作没有设置。
 */
export interface ProfileSummary {
  /** 档案的名字，即 `config set current_profile` 接受的写法。 */
  name: string;
  /** 是否为当前档案（`current_profile`），命令读取的就是它。 */
  current: boolean;
  /** 账号的 wxid（`wxid`）；没有设置时为 `null`。 */
  wxid: string | null;
  /** 微信的数据目录（`db_path`）；没有设置时为 `null`。 */
  dbPath: string | null;
  /** 是否设置了数据库密钥。 */
  decryptKey: boolean;
  /** 两个图片密钥是否都已设置。 */
  imageKeys: boolean;
  /** 是否设置了 AI 模型接口的密钥。 */
  aiKey: boolean;
  /** 能否打开数据库，即数据目录和数据库密钥都已设置。 */
  complete: boolean;
}

/** WeFlow 缓存的一部分（`cache list`），以及它占用的磁盘空间。 */
export interface CacheUsage {
  /** 这一部分的名字，即 `cache clear` 接受的写法。 */
  part: CachePart;
  /** `cache clear` 删除的文件和文件夹，不存在的也列出；`runtime` 和 `web` 只列出存在的。 */
  paths: string[];
  /** `paths` 中文件的总字节数。 */
  bytes: number;
  /** `paths` 中的文件数。 */
  files: number;
}

/** WeFlow 缓存中单独列出、单独清理的一部分。 */
export type CachePart = "images" | "voices" | "emojis" | "sns" | "analytics" | "api" | "keys" | "runtime" | "web";

/** `cache clear` 或 `cache clear-account` 将要删除的内容（`--dry-run`），供页面在删除前询问。 */
export interface RemovalPlan {
  /** 总是 `true`。 */
  dryRun: boolean;
  /** 将要删除的文件和文件夹，只列出存在的。 */
  paths: PlannedRemoval[];
  /** 它们的总字节数。 */
  bytes: number;
  /** 将要清除的档案键（`clear-account`）；`cache clear` 时为空。 */
  profileKeys: string[];
}

/** 将要删除的一个文件或文件夹。 */
export interface PlannedRemoval {
  /** 文件或文件夹。 */
  path: string;
  /** 占用的字节数；文件夹为其中所有文件的总和。 */
  bytes: number;
}

/** 在终端上要求确认、但没有得到确认的删除。 */
export interface Cancelled {
  /** 总是 `true`。 */
  cancelled: boolean;
}

/** `cache clear` 删除了什么。 */
export interface CacheCleared {
  /** 删除的文件和文件夹。 */
  removedPaths: string[];
  /** 删除的文件原来的总字节数。 */
  freedBytes: number;
  /** 没有删掉的路径及原因；全部删掉时省略。 */
  warnings?: string[];
}

/** `cache clear-account` 删除了什么。账号同时移出了档案（`db_path`、`wxid`、数据库密钥和图片密钥）。 */
export interface AccountCleared {
  /** 删除的文件和文件夹：WeFlow 为这个账号保存的缓存和见解记录，以及以账号命名的导出。 */
  removedPaths: string[];
  /** 没有删掉的路径及原因；全部删掉时省略。 */
  warnings?: string[];
}

/** `config` 的修改写入的配置文件。 */
export interface ConfigWritten {
  /**
   * 写入的配置文件；`config set config_path` 和 `config unset config_path` 时为此后使用的配置文件，
   * 后者找不到默认位置时为 `null`。
   */
  configPath: string | null;
  /**
   * `config set` 的键 WeFlow 不读取、但与一个读取的键只差一点（如 `decrypt_ky`）时，为那个读取的键，
   * 输入带档案前缀（`work.dbpath`）时带着同一个前缀（`work.db_path`）；键仍按输入的写法保存。其他情况省略。
   */
  didYouMean?: string;
}

/** WeFlow 的配置文件（`config list`）：各个档案，以及所有档案共用的设置。顶层不认识的键在读取时丢掉。 */
export interface ConfigStore {
  /** 命令读取的档案；新的配置文件中为 `default`。 */
  current_profile: string;
  /** 用 `weflow lang en|zh` 选择的输出语言；为 `None` 时跟随系统。 */
  lang: string | null;
  /** 保存在这里的 `weflow serve` 选项（`serve_*` 键），命令行没有给出时使用。 */
  serve: ServeSettings;
  /** 各个档案，以名称为键。 */
  profiles: Record<string, ProfileConfig>;
}

/**
 * 保存在配置文件中的 `weflow serve` 选项（#406），命令行没有给出某个选项时使用保存的值；
 * 开关与对应的命令行选项作用相同，`None` 表示使用默认值。
 */
export interface ServeSettings {
  /** 监听地址（`--host`）。 */
  host: string | null;
  /** 监听端口（`--port`）。 */
  port: number | null;
  /** 同时运行的任务数（`--max-tasks`）。 */
  max_tasks: number | null;
  /** 同时运行的其他命令数（`--max-reads`）。 */
  max_reads: number | null;
  /** 命令 API 的 `/api/` 媒体路由（图片、语音、视频和朋友圈的媒体）同时处理的请求数（`--max-media`）。 */
  max_media: number | null;
  /** 为命令 API 的每个请求在 stderr 输出一行（`--log-requests`）。 */
  log_requests: boolean | null;
  /** 运行 AI 见解（`--insight`）。 */
  insight: boolean | null;
  /** 是否开启原图自动下载；`None` 表示开启。 */
  image_auto_download: boolean | null;
  /** 启动时是否在浏览器中打开 WebUI；`false` 等于 `--no-browser`。 */
  open_browser: boolean | null;
}

/** 配置文件中的一个档案：一个账号及其设置。 */
export interface ProfileConfig {
  /** 微信的数据目录或账号目录（`db_path`）。 */
  db_path: string | null;
  /** 十六进制的数据库密钥（`decrypt_key`）。 */
  decrypt_key: string | null;
  /** 账号的 wxid（`wxid`）。 */
  wxid: string | null;
  /** 图片 XOR 密钥，0～255（`image_xor_key`）。 */
  image_xor_key: number | null;
  /** 图片 AES 密钥（`image_aes_key`）。 */
  image_aes_key: string | null;
  /** 缓存文件夹（`cache_path`），存放缓存的图片、语音、表情、朋友圈等；没有设置时为配置文件旁的 `cache`。 */
  cache_path: string | null;
  /** `weflow serve` 的命令 API 的访问令牌（`http_api_token`）。 */
  http_api_token: string | null;
  /**
   * 模型 API 的接口格式，`openai` 或 `anthropic`。保存为文字，手改过的配置文件因此仍能读取；
   * 两者都不是时按 `openai` 读取。
   */
  ai_model_api_format: string | null;
  /** 模型 API 的基础地址；没有设置时使用该接口格式的官方服务的地址。 */
  ai_model_api_base_url: string | null;
  /** 模型 API 的 Key。 */
  ai_model_api_key: string | null;
  /** 请求的模型名称。 */
  ai_model_api_model: string | null;
  /** 单次回复的 token 上限。 */
  ai_model_api_max_tokens: number | null;
  /** 是否开启 AI 见解。 */
  ai_insight_enabled: boolean | null;
  /**
   * 档案的其他键，在文件中写在档案的 `extra` 下：`config set` 按类型检查的键（如 `auto_download_whitelist`），
   * 以及原样保留的其余的键（如网页保存的设置）。
   */
  extra: Record<string, unknown>;
}

/** `weflow lang` 保存的语言：`en` 或 `zh`。 */
export interface LangSaved {
  /** `en` 或 `zh`。 */
  lang: string;
}

/** 导出写出的文件（`export sessions`、`contacts`、`footprint`）。 */
export interface ExportWritten {
  /** 写出的文件；带 `zip` 时为 zip 文件。 */
  out: string;
  /** 写出的格式：`json`、`csv`、`excel` 等。 */
  format: string;
  /** 写出的行数：会话数、联系人数，或者足迹时间线的行数；足迹的 JSON 没有。 */
  count?: number;
  /** Excel 才有：文字超过 32000 个字符、只写了开头的单元格数。 */
  truncated?: number;
  /** 要了头像时才有：各行的头像。 */
  avatars?: AvatarsCopied;
}

/** 导出复制到 `media/` 文件夹中的头像。 */
export interface AvatarsCopied {
  /** 页面上要显示头像的人数。 */
  requested: number;
  /** 其中复制了头像的人数。 */
  exported: number;
  /** 其中没有头像的人数：联系人没有头像、微信没有保存在本机又不下载，或者下载失败；页面上显示名字的首字。 */
  missing: number;
}

/** `group export-members` 或 `export-member-messages` 写出了多少。 */
export interface GroupExported {
  /** 写出的成员数或消息数。 */
  count: number;
  /** 成员的消息才有：其中内容没有读出来的消息数，照样写出（同 `export messages` 的 `unparsed`）。 */
  unparsed?: number;
  /** XLSX 才有：文字超过 32000 个字符、只写了开头的单元格数。 */
  truncated?: number;
}

/** `sns export` 写出了什么。 */
export interface SnsExported {
  /** 写出的文件；没有符合条件的动态、什么都没写时为空。 */
  filePath: string;
  /** 写出的动态数。 */
  postCount: number;
  /** 保存在它旁边 `media/` 文件夹中的媒体文件数。 */
  mediaCount: number;
  /** 写出的动态中内容没有读出来的条数：照样写出，读不出的各项为空。 */
  unparsed?: number;
  /** 带媒体时才有：没有取到的媒体文件数。 */
  mediaMissing?: number;
  /** 写成 `html` 时才有：动态作者的头像，没有头像地址的作者不算在内。 */
  avatars?: AvatarsCopied;
}

/** 一个会话按一种格式写出的消息（`export messages`）。 */
export interface MessagesExported {
  /** 写出的文件；打包成 zip 时为它在 zip 中的名字。 */
  out: string;
  /** 读到的消息数，除 `leftOut` 以外都写出。 */
  count: number;
  /** 会话的用户名。 */
  session: string;
  /** 写出的格式：`json`、`html`、`txt` 等。 */
  format: string;
  /**
   * 其中内容没有读出来的消息数：解压失败、整数列中存了其他类型的值，或者应当是 XML 却不是。它们照样写出，
   * 读不出的部分按占位文字或原样写。
   */
  unparsed?: number;
  /** Excel 才有：其中文字超过 32000 个字符、一个单元格放不下的消息数，只写了开头的 32000 个。 */
  truncated?: number;
  /** WeClone 才有：其中没有写出的消息数，即引用回复。 */
  leftOut?: number;
  /** 带 `media` 时复制到它旁边的媒体；不带时省略。 */
  media?: MediaCopied;
}

/** 消息的导出复制到 `media/` 文件夹中的媒体。 */
export interface MediaCopied {
  /** `media` 选中的种类的消息数。 */
  requested: number;
  /** 其中复制了文件的消息数。 */
  exported: number;
  /** 其中文件不在磁盘上，或者读不了、转换不了的消息数。 */
  missing: number;
  /** 媒体所在的文件夹，即导出文件旁边的 `media/<导出文件名>`；打包成 zip 时为它在 zip 中的路径。 */
  dir: string;
  /** 要了头像时才有：发言者的头像。 */
  avatars?: AvatarsCopied;
}

/** 一个会话写成几种格式（`export messages` 给了几个 `format`），或者打包成 zip（`zip`）。 */
export type MessagesBundle = MessagesFolder | MessagesZip;

/** 一个会话的几种格式，每种写成一个文件，放在同一个文件夹中。 */
export interface MessagesFolder {
  /** 这个文件夹。 */
  out: string;
  /** 写出的格式，按请求的顺序。 */
  formats: string[];
  /** 每种格式的文件，顺序同上。 */
  files: MessagesExported[];
}

/** 一个会话的各格式和它们的媒体打包成的 zip。 */
export interface MessagesZip {
  /** 这个 zip。 */
  out: string;
  /** 打包的格式，按请求的顺序。 */
  formats: string[];
  /** 每种格式的文件，名字为它在 zip 中的名字。 */
  files: MessagesExported[];
  /** 一起打包的媒体，`dir` 为 zip 中的文件夹；不带 `media` 时为 `null`。 */
  media: MediaCopied | null;
}

/** `export media` 复制了什么。 */
export interface MediaExport {
  /** 写出的文件数，与 `files` 的项数相同。 */
  exported: number;
  /** 找到的媒体消息数。 */
  found: number;
  /**
   * 文件写不出来的媒体消息数，即 `found` 减去 `exported`：文件不在磁盘上（微信还没有下载），或者读不了、
   * 转换不了；表情要联网才能取到。
   */
  missing: number;
  /** 按种类分的 `missing`，键为 `image`、`voice`、`video`、`emoji`、`file`；没有缺失的种类不列出。 */
  missingByKind: Record<string, number>;
  /** 导出的图片中只有缩略图的张数：在微信中打开原图之后再导出，才能得到高清图。 */
  thumbOnly: number;
  /** 查看过的会话数。 */
  sessions: number;
  /** 写入的文件夹；每个会话的文件在以会话命名的子文件夹中。 */
  out: string;
  /** 写出的文件。 */
  files: MediaFileExported[];
}

/** `export media` 写出的一个媒体文件。 */
export interface MediaFileExported {
  /** 会话的用户名。 */
  session: string;
  /** `image`、`voice`、`video`、`emoji` 或 `file`。 */
  kind: string;
  /** 文件名。 */
  fileName: string;
  /** 文件的路径。 */
  path: string;
  /** 消息的本地 ID（`localId`）。 */
  localId: number;
  /** 消息的发送时间。 */
  createTime: number;
  /** 图片才有：文件是否只是缩略图。 */
  isThumb?: boolean;
}

/**
 * 消息图片解密后的位置（`image decrypt`、`resolve-cache`）；失败时改为说明原因：作为命令的错误，
 * 或者作为 `image resolve-batch` 的一行。
 */
export interface ImageResult {
  /** 解密后的图片：它的路径；没有 `preferFilePath` 时为它的 data URL。失败时省略。 */
  localPath?: string;
  /** 出了什么错；成功时省略。 */
  error?: string;
  /**
   * 失败的原因：`not_found`、`decrypt_failed`、`unsupported_image`；
   * 既没有 md5 也没有 `.dat` 文件名的请求为 `invalid_arguments`。
   */
  failureKind?: string;
  /** 文件只是缩略图：原图不在磁盘上。 */
  isThumb?: boolean;
}

/** `image resolve-batch` 的回答：每个请求一个结果，顺序与请求一致。 */
export interface ImageBatch {
  /** 每个请求一个结果，顺序与请求一致：找到时有 `localPath`，找不到时有 `error`。 */
  rows: ImageResult[];
}

/** `image auto-download start` 收到停止请求（如 Ctrl+C）、撤除钩子后的回答。 */
export interface AutoDownloadStopped {
  /** 总是 `true`。 */
  stopped: boolean;
}

/**
 * `image auto-download status` 的回答：原图自动下载的钩子是否在微信中。
 *
 * `weflow serve` 为它自己运行的钩子回答 `--json` 文档（在 Windows x64 上，`serve_image_auto_download` 不为
 * `false` 时运行）；单独运行的命令，以及经 `serve` 以作业或带 `std` 运行的命令，回答的是自己的进程，而它不运行钩子。
 */
export interface AutoDownloadStatus {
  /** 钩子现在是否在微信中。 */
  isHooked: boolean;
  /** 挂钩的微信进程的 ID；没有挂钩时为 `null`。 */
  pid: number | null;
  /** 这台计算机是否支持原图自动下载（只有 Windows x64 支持）。 */
  supported: boolean;
}

/** 消息的视频及其封面所在的位置（`video info`），没有内容的字段省略。 */
export interface VideoInfo {
  /** 视频文件的路径。 */
  videoUrl?: string;
  /** 封面：`data:` URL；带 `--no-data-url` 时为 `file://` URL。 */
  coverUrl?: string;
  /** 小缩略图，形式与 `coverUrl` 相同。 */
  thumbUrl?: string;
  /** 视频是否在这台电脑上。 */
  exists: boolean;
}

/** 视频消息中写的 MD5（`video parse-md5`）；XML 中没有时为 `null`。 */
export interface VideoMd5 {
  /** 视频的 MD5，与消息的 `videoMd5` 相同。 */
  md5: string | null;
}

/** `web info` 的回答：`serve` 显示的网页版本，以及本机已有的版本。 */
export interface WebInfo {
  /** `serve` 启动时显示的版本，即本机已有、适用于这个 weflow 的一个版本；没有时为 `null`。 */
  inUse: string | null;
  /** `inUse` 的文件夹；没有时为 `null`。 */
  path: string | null;
  /** 用 `web use` 选定的版本；没有选定时为 `null`。 */
  picked: string | null;
  /** 这个 weflow 构建时对应的网页版本（默认版本）。 */
  builtIn: string;
  /** `serve` 最终显示的版本：本机没有时，`serve` 在运行时下载它，下载好后换成它。 */
  wanted: string | null;
  /** `wanted` 是否已在本机。 */
  downloaded: boolean;
  /** 存放网页版本的文件夹。 */
  store: string;
  /** 其中已有的版本。 */
  installed: string[];
  /** `serve` 不显示选定的版本（它不适用于这个 weflow）时的原因和处理办法；其他情况为 `null`。 */
  note: string | null;
}

/** 本机已下载的一个网页版本（`web list`、`web install`）。 */
export interface WebInstalled {
  /** 网页的版本，即 `web use` 接受的写法。 */
  version: string;
  /** 构建时对应的 API 版本（它的 `package.json` 中的 `weflow.apiVersion`）。 */
  apiVersion: string;
  /** 能配合使用的最低 weflow 版本（`weflow.minBackendVersion`）。 */
  minBackendVersion: string;
  /** 这个版本的文件夹。 */
  path: string;
  /** 是否为 `serve` 启动时显示的版本。 */
  inUse: boolean;
  /** 是否为用 `web use` 选定的版本。 */
  picked: boolean;
  /** 是否适用于这个 weflow。 */
  suits: boolean;
}

/** 已发布的一个网页版本（`web list --remote`）。 */
export interface WebPublished {
  /** 网页的版本，即 `web install` 接受的写法。 */
  version: string;
  /** 下载的大小，单位为字节。 */
  size: number;
  /** 构建时对应的 API 版本；元数据中没有时为 `null`。 */
  apiVersion: string | null;
  /** 能配合使用的最低 weflow 版本；元数据中没有时为 `null`。 */
  minBackendVersion: string | null;
  /** 是否适用于这个 weflow。 */
  suits: boolean;
  /** 不适用的原因；适用时为 `null`。 */
  why: string | null;
  /** 本机是否已经有这个版本。 */
  downloaded: boolean;
}

/** `web use` 选定的网页版本。 */
export interface WebChosen {
  /** 选定的版本；本机没有时先下载。 */
  version: string;
  /** 这个版本的文件夹。 */
  path: string;
}

/** `web update` 换到的网页版本。 */
export interface WebUpdated {
  /** 适用于这个 weflow 的最新正式版；没有正式版时为适用的最新预发布版。 */
  version: string;
  /** 更新前 `serve` 要显示的版本；没有时为 `null`。 */
  before: string | null;
  /** 这个版本的文件夹。 */
  path: string;
}

/** `web prune` 做了什么。 */
export interface WebPruned {
  /** 删除的版本：选定的版本和这个 weflow 的默认版本以外的全部版本。 */
  removed: string[];
  /** 删除之后本机还有的版本。 */
  kept: string[];
  /** 运行中的 `serve` 正在显示、因此保留到它停止的版本。 */
  shown: string[];
}

/** 扫描整个账号的结果（`db check`）：不认识的消息类型、缺少的表和列，以及读不出的内容。 */
export interface DbCheck {
  /** 读过的会话消息表数。 */
  tables: number;
  /** 读过的消息条数。 */
  messages: number;
  /** 未识别项，按种类和值排列；都认识时为空。 */
  items: UnrecognizedItem[];
  /** 认不出、但不列为未识别项的消息，按种类和值排列，不进报告；要求了全部（`all`）时才列出，没有时省略。 */
  unreported?: UnreportedItem[];
  /** 这些未识别项的报告；没有要求（`report`）或者没有未识别项时省略。 */
  report?: UnrecognizedReport;
}

/** 一种未识别项：它的形状和遇到的次数。 */
export interface UnrecognizedItem {
  /** 哪一类。 */
  kind: UnrecognizedKind;
  /** `localType`：消息的 `local_type`；`messageXml`：消息的基本类型，即 `local_type` 的低 32 位。其他种类省略。 */
  localType?: number;
  /** `missingTable`、`missingColumn`：表名，会话的消息表写作 `Msg_*`。其他种类省略。 */
  table?: string;
  /** `missingColumn`：列名。其他种类省略。 */
  column?: string;
  /**
   * `localType`、`messageXml`：这些消息的 XML 中出现过的标签名，不含值，按字母排列，最多 64 个。
   * 没有时省略。
   */
  tags?: string[];
  /**
   * `localType`、`messageXml`：这些消息的 XML 根元素（`<msg>` 等）上出现过的属性名，不含值，
   * 按字母排列，最多 64 个。名片这类只有一个带属性的根元素的消息靠它们看出是什么。没有时省略。
   */
  attributes?: string[];
  /**
   * `localType`、`messageXml`：这些消息的内容是什么样子，只有类别，不含内容，
   * 按 [`ContentForm`] 的顺序排列。没有时省略。
   */
  forms?: ContentForm[];
  /**
   * `localType`、`messageXml`：内容为文字（`text`）的消息，文字是什么样子，按字母排列，最多 8 种。
   * 与 `forms` 一样先去掉群消息开头的发送者，再把每个字符换成它的类别（数字为 `9`，ASCII 字母为 `a`，
   * 其他文字为 `字`，换行为 `↵`，其他空白为空格，竖线和反引号以外的 ASCII 标点照写，其余为 `·`），
   * 连续相同的只留一个，最长 24 个字符，更长的以 `…` 结尾；不含内容本身。如 `bob_x:3240:0` 写作 `a_a:9:9`。
   * 没有时省略。
   */
  textPatterns?: string[];
  /**
   * 遇到的次数。`db check` 中，消息类为消息的条数，表和列为缺它的表数，读不出的内容为单元格数；
   * 读取和导出中为遇到的次数，同一条消息读几次就计几次。
   */
  count: number;
}

/** 未识别项的种类。 */
export type UnrecognizedKind = "localType" | "messageXml" | "missingTable" | "missingColumn" | "compressedContent" | "oddCell";

/**
 * 未识别的消息的内容是什么样子（#1712）：只是类别，不含内容本身。
 * 去掉群消息开头的发送者、解开整段的转义之后判断。
 */
export type ContentForm = "empty" | "senderOnly" | "binary" | "markup" | "text";

/**
 * 认不出、但不列为未识别项的一种消息（#1712）：它的形状和条数。只在 `db check` 要求了全部（`all`）时列出，
 * 不进报告，读取和导出遇到时也不提示。
 */
export interface UnreportedItem {
  /** 哪一类。 */
  kind: UnreportedKind;
  /** `emptyContent`：消息的 `local_type`。其他种类省略。 */
  localType?: number;
  /** `appType`：app 消息的 `<type>`。其他种类省略。 */
  appType?: number;
  /** `appType`：这些消息的 XML 中出现过的标签名，不含值，按字母排列，最多 64 个。没有时省略。 */
  tags?: string[];
  /** 消息的条数。 */
  count: number;
}

/** 不列为未识别项的消息的种类。 */
export type UnreportedKind = "emptyContent" | "appType";

/** 未识别项的报告（#1533），按程序的语言写。由用户在浏览器里看过之后自己提交，WeFlow 不发送它。 */
export interface UnrecognizedReport {
  /** issue 的标题。 */
  title: string;
  /** 报告的全文，Markdown。 */
  body: string;
  /** 在 GitHub 上新建 issue 的链接，预填了标题和正文，最长约 8 KB。 */
  url: string;
  /** 链接放不下报告的全文：其中的正文只有开头的部分，要由用户把全文粘贴进去。 */
  truncated: boolean;
}

/** `db scan` 在一个文件夹下找到的账号，即含 `db_storage` 文件夹的子文件夹。 */
export interface DbScan {
  /** 扫描的文件夹，主目录已展开。 */
  root: string;
  /** 其中是账号目录的子文件夹；文件夹读不了时为空。 */
  accounts: ScannedAccount[];
}

/** `db scan` 找到的一个账号目录。 */
export interface ScannedAccount {
  /** 文件夹的名字，没有去掉后缀。 */
  wxid: string;
  /** 文件夹。 */
  path: string;
}

/** `weflow serve` 从启动到现在遇到的未识别项（`db unrecognized`），包括它在后台运行的命令遇到的。 */
export interface UnrecognizedSummary {
  /** 未识别项，按种类和值排列；没有时为空。 */
  items: UnrecognizedItem[];
  /** 这些未识别项的报告；没有未识别项时省略。 */
  report?: UnrecognizedReport;
}

/** `key db` 从微信读到的数据库密钥。 */
export interface DbKey {
  /** 数据库密钥；带 `save` 时写进了档案，这里省略。 */
  decrypt_key?: string;
  /** 挂钩的微信进程的 ID。 */
  pid: number;
  /** 带 `save` 时写入的档案键；不带时省略。 */
  saved?: string[];
}

/** `key image` 从 `kvcomm` 缓存推导、并用账号的图片校验过的图片密钥。 */
export interface ImageKeys {
  /** XOR 密钥；带 `save` 时写进了档案，这里省略。 */
  image_xor_key?: number;
  /** AES 密钥，16 个十六进制字符；带 `save` 时写进了档案，这里省略。 */
  image_aes_key?: string;
  /**
   * 两个密钥是否都校验过：AES 密钥能把缩略图的文件头解密成图片，并且有一张缩略图用这对密钥解码成完整的 JPEG；
   * 为 `false` 时只校验了 AES 密钥。
   */
  verified: boolean;
  /** 校验的方式：`jpeg_decode_and_xor_tail` 或 `aes_header_only`。 */
  verification: string;
  /** 推导出密钥的 code 来自哪些 `kvcomm` 文件。 */
  sources: CandidateSource[];
  /**
   * 读取 `kvcomm` 文件夹的情况：能列出的文件夹数 `readable_directories`、候选 code 的个数 `candidate_codes`，
   * 以及读不了的路径 `errors`。
   */
  collection: unknown;
  /** 扫描账号图片的情况：查看的目录项数 `entries_scanned`、可用的缩略图数 `valid_templates` 等。 */
  scan: unknown;
  /** 带 `save` 时写入的档案键；不带时省略。 */
  saved?: string[];
}

/** 读出 code 的 `kvcomm` 文件，以及读取文件名的方式。 */
export interface CandidateSource {
  /** 文件的路径。 */
  path: string;
  /** 读取文件名的方式：`loose_decimal_tokens`，即下划线之间的每个数字都当作一个 code。 */
  parsing: string;
}

/** `key image-mem`（Linux x64 和 macOS）的回答：在微信的内存中找到的 AES 密钥。 */
export interface ImageMemKey {
  /** 16 字节的 AES 密钥，写成 32 个十六进制字符；没有找到，或带 `save` 写进了档案时省略。 */
  image_aes_key?: string;
  /**
   * 不带 `--ciphertext` 时，账号的一张缩略图与 AES 密钥一起解码所用的 XOR 密钥；
   * 没有一张缩略图的 XOR 尾部通过校验，或带 `save` 写进了档案时省略。
   */
  image_xor_key?: number;
  /**
   * 找到 AES 密钥时确认它的方式：`jpeg_decode_and_xor_tail`（账号的一张缩略图用这对密钥解码成完整的 JPEG）、
   * `sample_first_blocks`（两张以上缩略图的第一个块解密成图片文件头）或 `first_block`（只检查了给出的密文）。
   */
  verification?: string;
  /** 读取了内存的微信进程的 ID。 */
  pid: number;
  /** 带 `save` 时写入的档案键；不带时省略。 */
  saved?: string[];
}

/**
 * `key processes`（macOS）的回答：正在运行的微信客户端，主程序在前。
 *
 * 不含 helper、`WeChatAppEx` 和 crashpad 进程。
 */
export interface WeChatProcesses {
  /** 这些进程；微信没有运行时为空。 */
  processes: WeChatProcess[];
}

/** 一个正在运行的微信客户端。 */
export interface WeChatProcess {
  /** 进程 ID。 */
  pid: number;
  /** 进程名。 */
  name: string;
  /** 可执行文件的路径。 */
  path: string;
  /** 是否为应用包的主程序（`…/Contents/MacOS/WeChat`）。 */
  main: boolean;
}

/** 会话中的图片（`chat images`），从新到旧，每张只列一次。 */
export interface ChatImages {
  /** 这些图片消息。 */
  images: ImageRef[];
}

/** 用来找到图片消息的文件的标识。 */
export interface ImageRef {
  /** 图片的 MD5，与消息的 `imageMd5` 相同；消息中没有时为 `null`。 */
  imageMd5: string | null;
  /** 图片的 `.dat` 文件名，与消息的 `imageDatName` 相同；消息中没有时为 `null`。 */
  imageDatName: string | null;
  /** 发送时间；消息没有时间时为 `null`。 */
  createTime: number | null;
}

/** 会话中的语音消息（`chat voice-messages`），从新到旧，每条只列一次。 */
export interface VoiceMessages {
  /** 这些语音消息。 */
  messages: MessageView[];
}

/** 各会话的图片和视频消息中的一页（`chat media-stream`），从新到旧。 */
export interface MediaStream {
  /** 这一页的消息。 */
  items: MediaStreamItem[];
  /** 这一页之后是否还有消息。 */
  hasMore: boolean;
  /** 下一页的 `offset`。 */
  nextOffset: number;
}

/** `chat media-stream` 中的一条消息。 */
export interface MediaStreamItem {
  /** 本地 ID，只在所在分片中唯一；与 `createTime` 一起是 `chat message` 查找消息所用的键。 */
  localId: number;
  /** 服务器 ID 的十进制字符串（可能超过 2^53）；消息没有服务器 ID 时为 `"0"`。 */
  serverId: string;
  /** 发送时间。 */
  createTime: number;
  /** 消息类型，与解析过的消息的 `localType` 相同。 */
  localType: number;
  /** 账号所有者发的为 1，否则为 0。 */
  isSend: number;
  /**
   * 发送者，与导出相同：系统消息和拍一拍中，撤回提示为撤回者，其他为会话；其余消息中，账号自己发的为账号，
   * 其他为行中的发送者，没有时为会话。
   */
  senderUsername: string;
  /** 微信保存的消息内容（常为 XML）。 */
  content: string;
  /** 消息的文字，写法与导出相同；没有文字时为 `null`。 */
  text: string | null;
  /** 图片的 MD5，与解析过的消息的 `imageMd5` 相同。 */
  imageMd5?: string;
  /** 图片的 `.dat` 文件名，与解析过的消息的 `imageDatName` 相同。 */
  imageDatName?: string;
  /** 视频的 MD5，视频文件以它命名，与解析过的消息的 `videoMd5` 相同。 */
  videoMd5?: string;
  /** 语音的时长，四舍五入到秒，与解析过的消息的 `voiceDurationSeconds` 相同；没有写明时长的和不是语音的省略。 */
  voiceDurationSeconds?: number;
  /** 语音在微信里「转文字」转出的文字，与解析过的消息的 `voiceTranscript` 相同；没有转过文字的和不是语音的省略。 */
  voiceTranscript?: string;
  /** 表情的 MD5。 */
  emojiMd5?: string;
  /** 表情在微信服务器上的地址。 */
  emojiCdnUrl?: string;
  /** app 消息的 `<type>`，与解析过的消息的 `xmlType` 相同。 */
  xmlType?: string;
  /** 文件名。 */
  fileName?: string;
  /** 文件的扩展名，不带点。 */
  fileExt?: string;
  /** 文件的 MD5。 */
  fileMd5?: string;
  /** 文件大小，单位为字节。 */
  fileSize?: number;
  /** 位置的纬度。 */
  locationLat?: number;
  /** 位置的经度。 */
  locationLng?: number;
  /** 位置的地点名称（`poiname`）。 */
  locationPoiname?: string;
  /** 位置的标签（`label`），即微信显示的地址。 */
  locationLabel?: string;
  /**
   * app 消息的种类（`link`、`file`、`music` 等），与导出的种类相同；不是 app 消息的消息（包括图片、语音、视频、
   * 表情和位置）省略。
   */
  appMsgKind?: string;
  /** 会话的用户名。 */
  sessionId: string;
  /** 会话的显示名，与会话列表相同。 */
  sessionDisplayName: string;
  /** `image` 或 `video`。 */
  mediaType: string;
}

/** 缓存中已解码的语音（`chat voice-cache`）；这个命令不做解码。 */
export interface VoiceCache {
  /** 缓存中是否有这条语音解码后的 WAV。 */
  hasCache: boolean;
  /** base64 编码的 WAV；没有时省略。 */
  data?: string;
}

/** `chat voice-preload` 预先解码的语音。 */
export interface VoicesPrepared {
  /** 这次解码的和缓存中已有的语音数。 */
  prepared: number;
}

/** `chat emoji` 下载的表情：会话最近 500 条消息中的表情。 */
export interface EmojisDownloaded {
  /** 找到的表情数。 */
  found: number;
  /** 这次下载的表情数，不含原来就有的。 */
  downloaded: number;
  /** 请求或写入失败的表情数；它们不在 `files` 中。 */
  failed: number;
  /** 磁盘上的表情，即原来就有的和这次下载的，按消息的顺序；一个都没找到时省略。 */
  files?: EmojiFile[];
}

/** `chat emoji` 在磁盘上的一个表情。 */
export interface EmojiFile {
  /** 表情的 MD5。 */
  md5: string;
  /** 下载之前是否就已经有了。 */
  cached: boolean;
  /** 文件的路径。 */
  path: string;
  /** 下载的字节数；原来就有的省略。 */
  size?: number;
}

/**
 * `chat group-hint` 保存的自己在这个群里的消息数；没有保存过时各项都省略。带 `set` 时只有保存的时间
 * `updatedAt`。
 */
export interface GroupHint {
  /** 账号所有者在这个群里的消息数。 */
  count?: number;
  /** 保存的时间，Unix 毫秒。 */
  updatedAt?: number;
  /** 记录从哪里读到，总是 `disk`。 */
  source?: string;
}

/** 命令写出的一个媒体文件（带 `out` 的 `chat image-data`、`video-data`、`voice-data`）。 */
export interface MediaWritten {
  /** 写出的文件。 */
  path: string;
  /** 文件的字节数。 */
  bytes: number;
}

/** base64 编码的 WAV 语音（不带 `out` 的 `chat voice-data`）。 */
export interface VoiceData {
  /** base64 编码的 WAV。 */
  data: string;
}

/** `sns media` 取回的一张朋友圈图片或一段视频。 */
export interface SnsMediaFetched {
  /** 带 `out` 时写入的文件；不带时省略。 */
  out?: string;
  /** 文件的 MIME 类型。 */
  contentType: string;
  /** 文件的字节数，有密钥时为解密后的大小。 */
  bytes: number;
  /** WeFlow 缓存它的位置。 */
  cachePath: string;
}

/** 微信的媒体服务器对 `sns debug-resource` 请求资源前几个字节的回答。 */
export interface SnsResourceProbe {
  /** HTTP 状态码。 */
  status: number;
  /** 与解密有关的回答头。 */
  headers: SnsResourceHeaders;
}

/** 与解密朋友圈资源有关的回答头；服务器没有给出的为 `null`。 */
export interface SnsResourceHeaders {
  /** `X-Enc` 头。 */
  "x-enc": string | null;
  /** `X-Time` 头。 */
  "x-time": string | null;
  /** `Content-Length` 头。 */
  "content-length": string | null;
  /** `Content-Type` 头。 */
  "content-type": string | null;
}

/** `sns download-emoji` 保存（或发现已经保存过）的朋友圈表情。 */
export interface SnsEmojiSaved {
  /** WeFlow 缓存中的文件。 */
  localPath: string;
}

/** `sns download-image` 下载的图片；是 `.dat` 格式时用图片密钥解密。 */
export type SnsImageDownload = SnsImageSaved | SnsImageInline;

/** 写进 `out` 的图片。 */
export interface SnsImageSaved {
  /** 下载的地址。 */
  url: string;
  /** 写出的文件。 */
  out: string;
  /** 图片的扩展名，带点。 */
  ext: string;
  /** 图片的字节数。 */
  size: number;
}

/** 不带 `out` 时以 base64 放在回答中的图片。 */
export interface SnsImageInline {
  /** 下载的地址。 */
  url: string;
  /** 图片的扩展名，带点。 */
  ext: string;
  /** 图片的字节数。 */
  size: number;
  /** `data:image/...;base64,` 形式的 URL。 */
  data: string;
}

/** `backup create` 写出的备份。 */
export interface BackupCreated {
  /**
   * 写出的备份文件：`out` 给出的 `.zip` 文件，或者写在 `out` 给出的文件夹中的
   * `weflow-backup-YYYYMMDD-HHMMSS.zip`。
   */
  out: string;
  /** 其中的文件数。 */
  entries: number;
  /** 备份的账号，即账号目录的名字（带后缀）。 */
  wxid: string;
  /** 创建备份的时间，Unix 秒。 */
  createdAt: number;
  /** 读不了、因而不在备份中的媒体和表情文件；没有时省略。 */
  skipped?: SkippedFile[];
  /** 复制期间微信仍在写入的数据库，备份中它们的主文件和 WAL 可能来自两个时刻；没有时省略。 */
  unsettled?: string[];
}

/** 因为读不了而没有写入备份的文件。 */
export interface SkippedFile {
  /** 它本来在备份中的路径。 */
  path: string;
  /** 系统给出的原因。 */
  reason: string;
}

/** 备份的内容（`backup inspect`）：压缩包中保存的清单。 */
export interface BackupManifest {
  /** 清单自身的格式版本。 */
  version: string;
  /** 创建时间，Unix 秒。 */
  created_at: number;
  /** 被备份的账号，即账号目录的名字（带后缀）。 */
  wxid: string;
  /** 写入备份的 WeFlow 的版本。 */
  weflow_version: string;
  /** 备份中的文件。 */
  entries: BackupEntry[];
  /** 媒体和表情中读不了、因而没有写入备份的文件。没有时省略，旧版 WeFlow 写的备份也没有这一项。 */
  skipped?: SkippedFile[];
  /** 复制期间微信一直在写入的数据库（在备份中的路径）：备份中它们的主文件和 WAL 可能属于两个时刻。没有时省略。 */
  unsettled?: string[];
}

/** 备份中的一个文件。 */
export interface BackupEntry {
  /**
   * 在备份中的路径：`db_storage/…`、`msg/attach/…`、`msg/video/…`、`msg/file/…` 或 `emojis/…`；
   * 旧版 WeFlow 写的备份还可能有 `FileStorage/…`。
   */
  path: string;
  /** 内容的 SHA-256，小写十六进制。 */
  sha256: string;
  /** 大小（字节）。 */
  size: number;
}

/** `backup restore` 把文件放到了哪里。 */
export interface BackupRestored {
  /** 恢复到的文件夹。 */
  restoredTo: string;
  /** WeFlow 的表情缓存，备份中的表情放回了这里；备份中没有表情时省略。 */
  stickersRestoredTo?: string;
}

/** 微信数据目录的默认位置（`db detect`）。 */
export interface DbCandidates {
  /** 本系统上微信默认存放数据目录的位置，不论是否存在。 */
  candidates: DbCandidate[];
}

/** 微信数据目录可能在的一个位置。 */
export interface DbCandidate {
  /** 目录，主目录已展开。 */
  path: string;
  /** 是否存在。 */
  exists: boolean;
}

/** 微信数据目录中的账号（`db wxid`）。 */
export interface DbAccounts {
  /** 其中找到的账号目录。 */
  accounts: DbAccount[];
}

/** 微信数据目录中的一个账号。 */
export interface DbAccount {
  /** 写成 `config set wxid` 接受的形式，即去掉账号目录名的后缀。 */
  wxid: string;
  /** 账号目录。 */
  path: string;
}

/** 数据库能用配置的密钥打开（`db test`）；打不开时回答错误。 */
export interface DbConnection {
  /** 打开了其中数据库的账号目录。 */
  accountDir: string;
}

/**
 * 账号所有者在一段日期内的足迹（`insight footprint`）。
 *
 * 说明和谁聊过、回复过谁、在哪里被 @。键沿用只读数据库层的写法，为 `snake_case`。时间为 Unix 秒，没有时为 0。
 */
export interface Footprint {
  /** 整个范围内的计数。 */
  summary: FootprintSummary;
  /** 范围内有消息的私聊，最近的在前。 */
  private_sessions: FootprintSession[];
  /** 各私聊的分段，按开始的时间排列：静默超过 1 小时后开始新的一段。 */
  private_segments: FootprintSegment[];
  /** 群里 @ 了账号所有者的消息，最新的在前；`@所有人` 也算。 */
  mentions: FootprintMention[];
  /** 这些消息所在的群，@ 得多的在前。 */
  mention_groups: MentionGroup[];
  /** 读取的情况。 */
  diagnostics: FootprintDiagnostics;
}

/** 足迹的计数。 */
export interface FootprintSummary {
  /** 在私聊中给账号所有者发过消息的人数。 */
  private_inbound_people: number;
  /** 其中账号所有者也发过消息的人数。 */
  private_replied_people: number;
  /** 账号所有者在私聊中发过消息的人数。 */
  private_outbound_people: number;
  /** `private_replied_people` 除以 `private_inbound_people`，0 到 1；没有人发来消息时为 0。 */
  private_reply_rate: number;
  /** 列出的 @ 的条数。 */
  mention_count: number;
  /** 这些 @ 所在的群数。 */
  mention_group_count: number;
}

/** 足迹中的一个私聊。 */
export interface FootprintSession {
  /** 对方的 wxid。 */
  session_id: string;
  /** 范围内对方发的消息数。 */
  incoming_count: number;
  /** 范围内账号所有者发的消息数。 */
  outgoing_count: number;
  /** 双方是否都发过消息。 */
  replied: boolean;
  /** 对方第一条消息的时间。 */
  first_incoming_ts: number;
  /** 在那之后账号所有者第一条消息的时间。 */
  first_reply_ts: number;
  /** 最后一条消息的时间。 */
  latest_ts: number;
  /** 打开聊天时定位到的消息（最后一条，时间为 `latest_ts`）的本地 ID。 */
  anchor_local_id: number;
}

/** 私聊中的一段。 */
export interface FootprintSegment {
  /** 对方的 wxid。 */
  session_id: string;
  /** 这一段在这个私聊的各段中的序号，从 1 开始。 */
  segment_index: number;
  /** 第一条消息的时间。 */
  start_ts: number;
  /** 最后一条消息的时间。 */
  end_ts: number;
  /** 从第一条消息到最后一条的秒数。 */
  duration_sec: number;
  /** 对方发的消息数。 */
  incoming_count: number;
  /** 账号所有者发的消息数。 */
  outgoing_count: number;
  /** 这一段的全部消息数。 */
  message_count: number;
  /** 双方是否都发过消息。 */
  replied: boolean;
  /** 对方第一条消息的时间。 */
  first_incoming_ts: number;
  /** 在那之后账号所有者第一条消息的时间。 */
  first_reply_ts: number;
  /** 打开聊天时定位到的消息（这一段的第一条，时间为 `start_ts`）的本地 ID。 */
  anchor_local_id: number;
}

/** 群里 @ 了账号所有者的一条消息。 */
export interface FootprintMention {
  /** 群的 ID，`…@chatroom`。 */
  session_id: string;
  /** 消息的本地 ID。 */
  local_id: number;
  /** 发送时间。 */
  create_time: number;
  /** 发送者；消息行中没有时为空。 */
  sender_username: string;
  /** 微信保存的消息文字。 */
  message_content: string;
  /** 消息的 `source` XML，其中列出了 @ 的人。 */
  source: string;
}

/** 账号所有者被 @ 过的一个群。 */
export interface MentionGroup {
  /** 群的 ID，`…@chatroom`。 */
  session_id: string;
  /** 其中列出的 @ 的条数。 */
  count: number;
  /** 其中最后一条的时间。 */
  latest_ts: number;
}

/** 读取足迹的情况。 */
export interface FootprintDiagnostics {
  /** 账号的消息库个数。 */
  scanned_dbs: number;
  /** 读取所用的毫秒数。 */
  elapsed_ms: number;
  /** 查看过的私聊数。 */
  private_session_count: number;
  /** 查看过的群聊数。 */
  group_session_count: number;
}

/** 导出窗口为请求的每个会话显示的统计（`chat export-stats`）。 */
export interface ExportStats {
  /** 以会话的用户名为键，按请求的顺序。 */
  data: Record<string, SessionExportStats>;
}

/** 一个会话在请求的时间范围内各类型的消息数，以及它的关系。 */
export interface SessionExportStats {
  /** 全部消息数。 */
  totalMessages: number;
  /** 语音消息数（类型 34）。 */
  voiceMessages: number;
  /** 图片数（类型 3）。 */
  imageMessages: number;
  /** 视频数（类型 43）。 */
  videoMessages: number;
  /** 表情数（类型 47）。 */
  emojiMessages: number;
  /** 转账数（子类型为 2000 的 app 消息）。 */
  transferMessages: number;
  /** 红包数（子类型为 2001 的 app 消息）。 */
  redPacketMessages: number;
  /** 语音和视频通话数（类型 50）。 */
  callMessages: number;
  /** 第一条消息的时间；没有消息时省略。 */
  firstTimestamp?: number;
  /** 最后一条消息的时间；没有消息时省略。 */
  lastTimestamp?: number;
  /** 群聊才有：账号所有者在群里的消息数。 */
  groupMyMessages?: number;
  /** 群聊才有：发过言的成员数。 */
  groupActiveSpeakers?: number;
  /** 群聊才有：群的成员数。 */
  groupMemberCount?: number;
  /** 群聊才有，带 `no-relations` 时省略：群成员中账号所有者的好友数。 */
  groupMutualFriends?: number;
  /** 私聊才有，带 `no-relations` 时省略：双方共同所在的群数。 */
  privateMutualGroups?: number;
}

/**
 * 群里的转账消息为双方显示的名字（`chat transfer-names`）。
 *
 * 名字依次取群昵称、联系人的备注、昵称和微信号，都没有时为用户名；账号自己没有群昵称时为服务端语言的「我」
 * （英文为 `Me`）。
 */
export interface TransferNames {
  /** 付款方的名字。 */
  payerName: string;
  /** 收款方的名字。 */
  receiverName: string;
}

/** 一条见解记录（`insight get`）；找不到记录时命令失败。 */
export interface InsightLookup {
  /** 这条记录。 */
  record: InsightRecord;
}

/** 引擎为一个会话写下的一条见解。 */
export interface InsightRecord {
  /** 记录的 UUID。 */
  id: string;
  /**
   * 所属的账号：`wxid:<wxid>`；没有 wxid 时为 `db:<hash>`（数据目录路径的 SHA-1 的前 16 位十六进制）；
   * 都没有时为 `default`。
   */
  accountScope: string;
  /** 写下的时间，Unix 毫秒。 */
  createdAt: number;
  /** 见解所关于的会话的 ID。 */
  sessionId: string;
  /** 会话的名称。 */
  displayName: string;
  /** 会话头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 写下的原因：`activity`、`silence`、`test` 等。 */
  triggerReason: string;
  /** 模型写的见解。 */
  insight: string;
  /** 是否已标为已读。 */
  read: boolean;
  /** 向模型提的问题和模型的回答。 */
  log: InsightRecordLog;
}

/** 为一条记录向 AI 模型提的问题，以及模型的回答。 */
export interface InsightRecordLog {
  /** 请求的接口格式；没有这一项的记录写于只有 OpenAI 格式的时候，读作 `openai`。 */
  format: ModelApiFormat;
  /** 请求的地址。 */
  endpoint: string;
  /** 回答的模型，用服务给出的名称；服务没有给出时为请求的模型。 */
  model: string;
  /** 回答的 token 上限。 */
  maxTokens: number;
  /** 提问的原因：`activity`、`silence`、`test` 等。 */
  triggerReason: string;
  /** 提问时是否带上了会话的最近消息。 */
  allowContext: boolean;
  /** 最多带上几条最近消息。 */
  contextCount: number;
  /** 发送的系统提示词。 */
  systemPrompt: string;
  /** 发送的用户提示词。 */
  userPrompt: string;
  /** 模型的原始回答。 */
  rawOutput: string;
  /** 从回答中得到的最终见解。 */
  finalInsight: string;
  /** 从提问到收到回答的用时，单位毫秒。 */
  durationMs: number;
  /** 收到回答的时间，Unix 毫秒。 */
  createdAt: number;
}

/** 模型接口的接口格式，即请求和回答的格式。 */
export type ModelApiFormat = "openai" | "anthropic";

/** 账号见解记录中的一页（`insight records`），最新的在前，并带上全部记录的计数。 */
export interface InsightRecords {
  /** 这一页的记录。 */
  records: InsightSummary[];
  /** 符合筛选条件的记录数。 */
  total: number;
  /** 账号今天写下的记录数，不论筛选条件。 */
  todayCount: number;
  /** 账号还没读的记录数，不论筛选条件。 */
  unreadCount: number;
  /** 所有有记录的会话，记录多的在前，不论筛选条件。 */
  contacts: InsightContact[];
}

/** 列表和事件中的一条见解记录，不含它的日志。 */
export interface InsightSummary {
  /** 记录的 ID，即 `insight get` 接受的写法。 */
  id: string;
  /** 写下记录的时间，Unix 毫秒。 */
  createdAt: number;
  /** 记录所说的会话。 */
  sessionId: string;
  /** 写下记录时会话的名字。 */
  displayName: string;
  /** 会话头像的地址；没有时省略。 */
  avatarUrl?: string;
  /** 写下它的原因：`activity`、`silence`、`test` 等。 */
  triggerReason: string;
  /** 模型写的见解。 */
  insight: string;
  /** 是否已标为已读。 */
  read: boolean;
}

/** 一个有见解记录的会话。 */
export interface InsightContact {
  /** 会话的用户名。 */
  sessionId: string;
  /** 会话的名字，取自它的一条记录。 */
  displayName: string;
  /** 它的记录数。 */
  count: number;
  /** 头像的地址；没有时省略。 */
  avatarUrl?: string;
}

/**
 * 见解引擎今天为一个会话写了几条见解（`insight today-stats`）。
 *
 * 计数只保存在运行引擎的进程的内存中：`serve --insight` 由服务进程回答，其他情况下为空。
 */
export interface InsightTodayStat {
  /** 会话的用户名。 */
  sessionId: string;
  /** 今天为它写下的记录数。 */
  count: number;
  /** 写下的时间，服务端所在时区的 `HH:MM`。 */
  times: string[];
}

/** `insight mark-read` 的回答；找不到记录时命令失败。 */
export interface InsightMarked {
  /** 标为已读的记录。 */
  id: string;
}

/** `insight clear` 的回答。 */
export interface InsightCleared {
  /** 删除的记录数。 */
  removed: number;
}

/** `insight clear` 将要删除多少（`--dry-run`），供页面在删除前询问。 */
export interface InsightClearPlan {
  /** 总是 `true`。 */
  dryRun: boolean;
  /** 将要删除的记录数。 */
  records: number;
}

/** `insight scan` 的回答：静默扫描写下的见解。 */
export interface InsightScan {
  /** 写下的记录。 */
  records: InsightSummary[];
}

/** 模型接口提供的模型（`insight models`），按服务列出的样子。 */
export interface ModelList {
  /** 请求所用的接口格式。 */
  format: ModelApiFormat;
  /** 请求的地址，即模型列表的地址。 */
  endpoint: string;
  /** 这些模型，按服务给出的顺序。 */
  models: ModelInfo[];
}

/** 服务提供的一个模型（`GET /v1/models`）。 */
export interface ModelInfo {
  /** 填进 `ai_model_api_model` 的值。 */
  id: string;
  /** 服务显示的名称，服务给出时才有。 */
  displayName?: string;
}

/**
 * `insight test`、`trigger` 和 `footprint-summary` 的回答；没有设置 AI 或 AI 没有回答时，命令改为失败，
 * 报错中写明发生了什么。
 */
export interface InsightReply {
  /** 发生了什么，使用服务端的语言。 */
  message?: string;
  /** 写下的记录（`trigger`）。 */
  record?: InsightSummary;
  /** 写出的总结（`footprint-summary`）。 */
  insight?: string;
  /** 问题发到了哪里、得到了什么回答（`test`）。 */
  probe?: ModelProbe;
}

/** `insight test` 向模型接口问了什么、它回答了什么。 */
export interface ModelProbe {
  /** 请求所用的接口格式。 */
  format: ModelApiFormat;
  /** 请求的地址。 */
  endpoint: string;
  /** 回答的模型，按服务给出的名字；服务没有给出时为请求的模型。 */
  model: string;
  /** 回答，去掉了首尾空白。 */
  reply: string;
  /** 从请求到回答的毫秒数，包括重试。 */
  durationMs: number;
  /** 暂时失败后重试的次数。 */
  retries: number;
}

/**
 * `/jobs` 回答的一个作业（`Prefer: respond-async`，#398）：运行的命令、进度和结束的情况。
 * 时间都是 Unix 毫秒。
 */
export interface Job {
  id: string;
  status: JobStatus;
  /** 作业运行的命令行，第一项是 `weflow`（如 `weflow --json --progress export messages …`）。 */
  command: string[];
  createdAt: number;
  startedAt: number | null;
  finishedAt: number | null;
  exitCode: number | null;
  /** 同步请求会得到的 HTTP 状态。 */
  httpStatus: number | null;
  /** 最后一个 `progress` 事件。 */
  progress: unknown;
  /** 以 `return=file` 启动的作业成功后写出的文件，用 `GET /jobs/{id}/file` 取得。 */
  file: JobFile | null;
  /** 命令的 `--json` 文档；只出现在 `GET /jobs/{id}`、`DELETE /jobs/{id}` 的回答和 `result` 事件中。 */
  result?: unknown;
}

export type JobStatus = "queued" | "running" | "succeeded" | "failed" | "cancelled";

/** 作业写出的文件。 */
export interface JobFile {
  /** 文件名。 */
  name: string | null;
  /** 字节数；读不到文件时为 `null`。 */
  size: number | null;
}

/** `GET /jobs/events` 的 `progress` 事件的数据（#1351）：运行中的作业和它的进度。 */
export interface JobProgressEvent {
  /** 作业的 ID。 */
  id: string;
  /** 作业最后一个 `progress` 事件；还没有时为 `null`。 */
  progress: unknown;
}

/**
 * 出了什么错（失败的回答中的 `error`）：`code` 是失败的种类，`message` 是给人看的说明，
 * `details` 是某些错误码附带的信息。
 */
export interface Error {
  /** 失败的种类，供程序区分。 */
  code: string;
  /** 给人看的错误说明，语言与这次运行的相同。 */
  message: string;
  /** 某些错误码在说明之外附带的信息；没有时省略。 */
  details?: unknown;
}

/** 微信的某张表中的一行，带它的各列；列由微信决定，这里不再细述 */
export type Row = Record<string, unknown>;

export interface Failure {
  success: false;
  error: Error;
}

/** 契约描述的每条命令的回答中的 `data`，以命令名为键。 */
export interface Answers {
  "analytics exclude-candidates": ExcludeCandidate[];
  /** 统计时排除的用户名，即保存的排除列表 */
  "analytics excluded": string[];
  "analytics overall": OverallStatistics;
  "analytics rankings": ContactRank[];
  "analytics time": TimeDistribution;
  "backup create": BackupCreated;
  "backup inspect": BackupManifest;
  "backup restore": BackupRestored;
  /** 关注的公众号：微信的联系人表中的行，每行带 `lastTime`，即它的会话中最后一条消息的时间（没有消息时为 null） */
  "biz accounts": {
    accounts: Row[];
  };
  "biz messages": BizMessages;
  "biz pay-records": PayRecords;
  /** 删除了什么；带 `dry-run` 时为将要删除什么 */
  "cache clear": CacheCleared | RemovalPlan | Cancelled;
  /** 删除了什么；带 `dry-run` 时为将要删除什么 */
  "cache clear-account": AccountCleared | RemovalPlan | Cancelled;
  "cache list": CacheUsage[];
  /** 带 `parsed=true` 时为排好序、分好类的联系人；否则为微信的联系人表中的行 */
  "chat contacts": Contact[] | Row[];
  /** 请求的每个会话，以及它有多少条消息 */
  "chat counts": Record<string, number>;
  "chat date-counts": SessionDateCounts;
  "chat dates": SessionDates;
  /** 会话的详情；带 `fast` 时只有对方是谁、有多少条消息；带 `extra` 时只有消息存放在哪里 */
  "chat detail": SessionDetail | SessionFacts | SessionTables;
  "chat emoji": EmojisDownloaded;
  "chat export-stats": ExportStats;
  "chat group-hint": GroupHint;
  "chat image-data": MediaWritten;
  "chat image-info": ImageInfo;
  "chat images": ChatImages;
  "chat media-stream": MediaStream;
  /** 带 `parsed=true` 时为聊天窗口显示的这条消息；否则为微信保存的这条消息，以及查询命令列出它时的样子 */
  "chat message": ParsedMessage | MessageLookup;
  /** 带 `parsed=true` 时为聊天窗口显示的消息；否则为微信保存的原样，每条带 `_cursor` */
  "chat messages": ParsedMessage[] | MessageRow[];
  "chat resources": ResourcePage;
  /** 搜到的消息，每条带 `_session_id`：带 `parsed=true` 时为聊天窗口显示的样子；否则为微信保存的原样，每条带 `_cursor` */
  "chat search": ParsedMessage[] | SearchHit[];
  "chat sessions": Session[];
  /** 请求的每个会话，以及它是否折叠、免打扰和置顶 */
  "chat statuses": Record<string, ChatStatus>;
  "chat tab-counts": TabCounts;
  "chat transfer-names": TransferNames;
  "chat video-data": MediaWritten;
  "chat voice-cache": VoiceCache;
  /** 写到 `out` 的 WAV；没有 `out` 时为 base64 编码的 WAV */
  "chat voice-data": MediaWritten | VoiceData;
  "chat voice-messages": VoiceMessages;
  "chat voice-preload": VoicesPrepared;
  "config clear": ConfigWritten;
  "config list": ConfigStore;
  /** 配置文件的路径 */
  "config path": string;
  "config profiles": ProfileSummary[];
  /** 删除了档案的配置文件；没有确认时为 `cancelled` */
  "config remove-profile": ConfigWritten | Cancelled;
  "config set": ConfigWritten;
  "config unset": ConfigWritten;
  "db check": DbCheck;
  "db detect": DbCandidates;
  "db scan": DbScan;
  "db test": DbConnection;
  "db unrecognized": UnrecognizedSummary;
  "db wxid": DbAccounts;
  "export contacts": ExportWritten;
  "export footprint": ExportWritten;
  "export media": MediaExport;
  /** 写出的文件；给了几种格式或 `zip` 时，为文件夹或 zip，以及每种格式的文件 */
  "export messages": MessagesExported | MessagesBundle;
  "export sessions": ExportWritten;
  "group export-member-messages": GroupExported;
  "group export-members": GroupExported;
  "group hours": GroupHours;
  "group list": GroupChat[];
  "group media": GroupMedia;
  "group member": MemberAnalytics;
  "group member-messages": MemberMessages;
  "group members": GroupMembers;
  "group ranking": GroupRank[];
  "image auto-download start": AutoDownloadStopped;
  "image auto-download status": AutoDownloadStatus;
  "image decrypt": ImageResult;
  "image resolve-batch": ImageBatch;
  "image resolve-cache": ImageResult;
  /** 删除了什么；带 `dry-run` 时为将要删除什么 */
  "insight clear": InsightCleared | InsightClearPlan | Cancelled;
  "insight footprint": Footprint;
  "insight footprint-summary": InsightReply;
  "insight get": InsightLookup;
  "insight mark-read": InsightMarked;
  "insight models": ModelList;
  "insight records": InsightRecords;
  "insight scan": InsightScan;
  "insight test": InsightReply;
  "insight today-stats": InsightTodayStat[];
  "insight trigger": InsightReply;
  "key db": DbKey;
  "key image": ImageKeys;
  "key image-mem": ImageMemKey;
  "key processes": WeChatProcesses;
  "lang": LangSaved;
  "report annual generate": AnnualReport;
  "report annual years": ReportYears;
  "report dual generate": DualReport;
  "sns debug-resource": SnsResourceProbe;
  "sns download-emoji": SnsEmojiSaved;
  "sns download-image": SnsImageDownload;
  "sns export": SnsExported;
  "sns media": SnsMediaFetched;
  /** 每个发过朋友圈的人有多少条动态，以用户名为键；带 `user` 时为这一个人的 */
  "sns post-counts": Record<string, number> | UserPosts;
  "sns stats": SnsStats;
  "sns timeline": SnsTimeline;
  "sns users": SnsUsers;
  "video info": VideoInfo;
  "video parse-md5": VideoMd5;
  "web info": WebInfo;
  "web install": WebInstalled;
  /** 已下载的版本；带 `remote` 时为已发布的版本 */
  "web list": WebInstalled[] | WebPublished[];
  "web prune": WebPruned;
  "web update": WebUpdated;
  "web use": WebChosen;
}
