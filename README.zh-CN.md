# WeFlow CLI

[![CI](https://img.shields.io/github/actions/workflow/status/334456777/WeFlow/ci.yml?branch=main&label=CI)](https://github.com/334456777/WeFlow/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/334456777/WeFlow)](https://github.com/334456777/WeFlow/releases/latest)
[![License](https://img.shields.io/github/license/334456777/WeFlow)](LICENSE)

[English](README.md) | **简体中文**

`weflow` 是读取、分析和导出本地微信 4.0 及以上版本聊天记录的命令行工具，直接在终端运行。

- 默认输出便于阅读的文本，加 `--json` 则输出 JSON，方便脚本处理。
- 支持[会话与消息](https://github.com/334456777/WeFlow/wiki/聊天与媒体命令#会话与消息)、[联系人](https://github.com/334456777/WeFlow/wiki/聊天与媒体命令#联系人与群)、[朋友圈](https://github.com/334456777/WeFlow/wiki/朋友圈)、[私聊/群聊统计分析](https://github.com/334456777/WeFlow/wiki/统计与报告)、[年度报告](https://github.com/334456777/WeFlow/wiki/统计与报告#年度报告)与[双人报告](https://github.com/334456777/WeFlow/wiki/统计与报告#双人报告)。
- 消息导出支持 9 种格式：`txt`、`json`、`arkme-json`、`chatlab`、`chatlab-jsonl`、`excel`、`weclone`、`html`、`sql`，也能导出图片、语音、视频和表情包。
- `weflow serve` 提供所有命令的 HTTP 接口和网页界面（[WebUI](https://github.com/334456777/WeFlow/wiki/WebUI)）。在 Windows 上双击 `weflow.exe` 就会运行 `weflow serve` 并在浏览器中打开网页，关闭窗口即停止。

## 安装

从 [Releases](https://github.com/334456777/WeFlow/releases/latest) 下载对应平台的压缩包，解压后就能使用里面的 `weflow`。

也可以从源码构建并安装：

```bash
make install
weflow --help
```

卸载：`make uninstall`

## 切换中英文

```bash
weflow lang zh
```

语言设置及优先级见 Wiki 的[命令参考-语言](https://github.com/334456777/WeFlow/wiki/命令参考#语言)。

## 首次设置与导出（必要步骤）

支持微信 4.0 及以上版本，需要至少登录过一次账号、发送过消息并打开过图片。下面的步骤以 Windows 为例，请**以管理员身份运行 PowerShell**。详细转到 [Windows 首次设置](https://github.com/334456777/WeFlow/wiki/Windows-首次设置) [macOS 首次设置](https://github.com/334456777/WeFlow/wiki/macOS-首次设置) [Linux 首次设置](https://github.com/334456777/WeFlow/wiki/Linux-首次设置)。

1. 设置微信数据目录
```powershell
weflow db detect
```
> stdout: `db_path: C:\Users\<你>\Documents\xwechat_files`

```powershell
weflow config set db_path "C:\Users\<你>\Documents\xwechat_files"
```

2. 设置你的 wxid
```powershell
weflow db wxid
```
> stdout: `wxid: wxid_xxxxxxxx`

```powershell
weflow config set wxid wxid_xxxxxxxx
```

3. 获取并保存数据库密钥（[详细见下文](#key-db)）
```powershell
weflow key db --save
```
> stdout: `已获取数据库密钥，已保存到当前档案`

4. 获取并保存图片密钥
```powershell
weflow key image --save
```
> stdout: `已获取图片密钥，已保存到当前档案`

5. 确认数据库可以打开
```powershell
weflow db test
```
> stdout: `accountDir: C:\Users\<你>\Documents\xwechat_files\wxid_xxxxxxxx_xxxx`<br>stdout: `connected: true`

6. 查看配置文件位置
```powershell
weflow config path
```

> stdout: `C:\Users\<你>\AppData\Roaming\weflow\config.json`

7. 尝试列出会话并导出聊天记录（私聊的会话 ID 是对方的 wxid，群聊是 `xxx@chatroom`）
```powershell
weflow chat sessions
weflow export messages <会话 ID> --format html --out chat.html
```

需要导出为其他格式（`txt`、`json`、`excel`、`sql` 等）、按日期或发送者筛选、连同图片等媒体一起导出，见 Wiki 的[消息导出-格式](https://github.com/334456777/WeFlow/wiki/消息导出#格式)。

---
<a id="key-db"></a>**`weflow key db` 做了什么？** <br>数据库密钥在微信打开数据库时在内存中生成，命令从对应的内存位置提取 `decrypt_key`：

```
检测到微信正在运行（pid 31912）请先完全退出微信：
右下角托盘图标 → 右键 → 退出微信
等待微信退出…（剩余 178 秒自动退出）
微信已退出，请重新打开微信。
等待微信启动…（剩余 171 秒自动退出）
检测到微信（pid 20816）请在登录窗口点击「进入微信」。
等待密钥…（剩余 150 秒自动退出）
已获取数据库密钥，已保存到当前档案
```
180 秒的自动退出时间可以用 `weflow key db --timeout <秒>` 调整。

完整的流程和各平台的实现见 Wiki 的[密钥获取-数据库密钥](https://github.com/334456777/WeFlow/wiki/密钥获取#数据库密钥)。

## CLI 不支持的功能

WeFlow Rust CLI 以**只读**方式打开数据库，不会修改微信数据库，也没有修改数据库的命令。WeFlow 桌面端的一些功能（语音转文字、弹窗等桌面进程功能）也没有实现。

详细清单见 Wiki 的[不支持的功能](https://github.com/334456777/WeFlow/wiki/不支持的功能)。

## 文档

[WeFlow Wiki](https://github.com/334456777/WeFlow/wiki)

## 赞助

如果 WeFlow CLI 对你有帮助，可以通过 [GitHub Sponsors](https://github.com/sponsors/334456777) 支持它的开发。

# 免责声明
<div id="disclaimer">

## 1. 项目目的与性质
项目（以下简称“本项目”）是作为一个技术研究与学习工具而创建的，旨在探索和学习文本统计与分析技术。本项目基于[Attention Is All You Need](https://arxiv.org/abs/1706.03762)，纯[SI](https://www.whitehouse.gov/presidential-actions/2026/09/inaugurating-the-era-of-super-intelligence/)全自动生成0%人工成分。

<table>
  <tr>
    <td><img src="docs/images/SSD.JPG" alt="SSD" width="150"></td>
    <td><img src="docs/images/PMM.JPG" alt="PMM" width="150"></td>
    <td><img src="docs/images/HDD.JPG" alt="HDD" width="150"></td>
    <td><img src="docs/images/MONITOR.JPG" alt="MONITOR" width="150"></td>
  </tr>
</table>

<table>
  <tr>
    <td><img src="docs/images/MB.JPG" alt="MB" width="150"></td>
    <td><img src="docs/images/GPU.JPG" alt="GPU" width="150"></td>
    <td><img src="docs/images/RAM.JPG" alt="RAM" width="150"></td>
  </tr>
</table>

## 2. 法律合规性声明
本项目开发者（以下简称“开发者”）郑重提醒用户在下载、安装和使用本项目时，严格遵守中华人民共和国相关法律法规，包括但不限于《中华人民共和国网络安全法》、《中华人民共和国反间谍法》等所有适用的国家法律和政策。用户应自行承担一切因使用本项目而可能引起的法律责任。

## 3. 使用目的限制
本项目严禁用于任何非法目的或非学习、非研究的商业行为。本项目不得用于任何形式的非法侵入他人计算机系统，不得用于任何侵犯他人知识产权或其他合法权益的行为。用户应保证其使用本项目的目的纯属个人学习和技术研究，不得用于任何形式的非法活动。

## 4. 收集的数据
本项目不会收集、存储或传输任何用户数据，所有操作均在本地进行。用户在使用本项目时，应确保其行为符合相关法律法规的要求。

## 5. 免责声明
开发者已尽最大努力确保本项目的正当性及安全性，但不对用户使用本项目可能引起的任何形式的直接或间接损失承担责任。包括但不限于由于使用本项目而导致的任何数据丢失、设备损坏、法律诉讼等。

## 6. 知识产权声明
本项目以 [Unlicense](LICENSE) 发布。取自其他项目的代码沿用原项目的许可，许可文件放在代码所在的文件夹：
- `crates/weflow-native/src/windows_db_key/`：[MIT](crates/weflow-native/src/windows_db_key/LICENSE)，来自 [wx_key](https://github.com/ycccccccy/wx_key)
- `crates/weflow-native/src/macos_key_helper/`、`crates/weflow-native/src/linux_key_helper/`：[CC BY-NC-SA 4.0](crates/weflow-native/src/macos_key_helper/LICENSE)，来自 [WeFlow 桌面版](https://github.com/hicccc77/WeFlow)
- `crates/weflow-silk/vendor/`：[Skype SILK SDK 的许可](crates/weflow-silk/vendor/LICENSE-SKYPE.txt)
- `web/vendor/liquid-glass/`：[MIT](web/vendor/liquid-glass/LICENSE)，来自 [Liquid Glass UI](https://github.com/bilalgursen/liquid-glass)

本项目部分基于他人的成果：本软件部分基于 Independent JPEG Group 的工作（this software is based in part on the work of the Independent JPEG Group）。程序中所含的库和其他代码的许可证，见各发布包的 `licenses` 文件夹（`THIRD-PARTY-LICENSES.html`）。
</div>
