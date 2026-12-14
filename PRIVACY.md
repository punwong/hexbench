# HexBench Privacy Policy · HexBench 隐私政策

[中文](#中文) · [English](#english)

## English

**Effective December 14, 2026** · This policy covers the HexBench desktop app for Windows published by [punwong](https://github.com/punwong), including the WinGet submission for v0.1.3 and the features available in v0.14.8.

HexBench works without a HexBench account. The app does not send usage analytics, advertising identifiers or automatic crash reports to the developer. It does make network requests for updates and for the features described below.

### What the app uses and stores on your PC

- **Desktop controls.** HexBench reads cursor position, display layout, keyboard and mouse state, and information about the active window or process to handle shortcuts, gestures, desktop switching and app-specific settings. When you paste or send content, the Windows clipboard or the receiving app may retain a copy. Check the destination before sending.
- **Settings and personal content.** HexBench saves settings in `%APPDATA%\io.github.hexbench\config.json` and can keep the previous copy in `config.json.bak`. In v0.1.3 this includes quick-phrase titles and text, which may contain private messages, and target window settings. In v0.14.8 settings can include folder paths, website URLs, filenames of pinned notes, display layouts and recorded keyboard shortcuts. Treat these files as private. The configuration as a whole is readable JSON.
- **Files and notes in v0.14.8.** The app reads folders and thumbnails to display your files. It stores Markdown notes and images in your chosen folder, by default `HexBench 收藏` under Documents. For sorting, `usage.json` beside the configuration records file paths, open counts and last-opened times. It keeps up to 4,000 entries. Thumbnail caches and images pasted into file dialogs can remain under `%LOCALAPPDATA%\io.github.hexbench`.
- **Development builds after v0.14.8.** When upgrading a local configuration that still contains quick phrases, HexBench tries to archive them in readable `hexbench-phrases-v2.json` beside the configuration file. If archiving fails, the local field is retained. Neither the archive nor that field is included in WebDAV uploads by these builds. Deleting notes leaves their image files in place. Review the archive, backups, Recycle Bin and image folder when removing private data.
- **Diagnostics.** Local logs and diagnostic reports can contain paths, settings, URLs and error details. Review and redact them before sharing. Posting a report on a public issue makes it visible to others.

### Optional WebDAV sync

You choose the server and initiate each connection test, upload or download. Testing contacts the server to check access. Uploading writes a configuration snapshot to `hexbench-config.json` in the selected collection. Downloading reads that file and applies settings locally. If you do not use these actions, HexBench does not send a configuration to WebDAV.

**What the server receives.** The uploaded JSON includes the configured WebDAV address and username and can include the personal content and settings listed above, including quick phrases in v0.1.3. It excludes the saved password value. In v0.14.8, separate note files, images, file contents and `usage.json` are outside the configuration upload. A cloud folder you choose may sync those files independently.

**Credentials and transport.** HexBench protects the saved WebDAV password with Windows DPAPI for the current Windows user and stores the encrypted value in `config.json` under `sync.password`. WebDAV requests use HTTP Basic authentication, so the selected server receives credentials for authentication. Use a trusted **HTTPS** address without embedded secrets. Plain HTTP exposes credentials and content in transit. The app does not separately encrypt the uploaded JSON for storage on the server. Your provider or server administrator controls access, logs, backups and retention under its own policies.

### Updates, websites and other connections

- v0.1.3 checks for updates when requested. v0.14.8 also checks shortly after launch and about every ten minutes while running, and can download updates in the background. The default source is [GitHub Releases](https://github.com/punwong/hexbench/releases). A configured mirror and the hosts serving downloads may also receive requests. Requests expose ordinary connection details such as your IP address, time, requested resource and HTTP headers. Update checks do not send your phrases, notes or configuration.
- In v0.14.8, adding or opening websites, fetching titles or icons and displaying remote Markdown images can contact the relevant sites. Embedded websites may use cookies and local storage and receive information you enter. External apps, sites, network folders and sync services you use handle data under their own policies.

### Retention, removal and contact

Settings and user files remain until replaced or deleted. To remove specific content, delete it in the app or its storage folder. To reset local data, quit HexBench from the tray, save anything you want to keep and review `%APPDATA%\io.github.hexbench` and `%LOCALAPPDATA%\io.github.hexbench` for configuration, backups, logs, browser data and caches. Remove the unwanted files, including any configuration backups. A crash log may also remain at `%TEMP%\hexbench-panic.log`. Remove notes, images and other user files separately from their chosen folders. Uninstalling alone may leave data behind.

To stop WebDAV transfers, stop using the sync actions. To remove stored credentials, quit the app and clear `sync.password` in the local configuration and remove old backups, or reset the configuration. You can revoke an app password at your provider. Delete `hexbench-config.json` on the server separately and check the provider's trash, version history and backup policy. Deleting a local copy does not remove remote copies.

For privacy questions, [contact the maintainer on GitHub](https://github.com/punwong/hexbench/issues). Issues are public. Do not post passwords, private text or unredacted configuration files.

## 中文

**生效日期为 2026 年 12 月 14 日**。本政策适用于 [punwong](https://github.com/punwong) 发布的 Windows 桌面应用 HexBench，涵盖提交至 WinGet 的 v0.1.3 和 v0.14.8 提供的功能。

使用 HexBench 无需注册账号。应用不会向开发者发送使用情况分析数据、广告标识符或自动崩溃报告。检查更新和使用下列联网功能时，应用会发出网络请求。

### 本机数据及用途

- **桌面操作。** 为响应热键、手势、虚拟桌面切换和针对特定程序的设置，HexBench 会读取光标位置、显示器布局、键鼠状态以及前台窗口或进程信息。粘贴或发送内容时，Windows 剪贴板或接收程序可能保留副本。发送前请确认目标窗口。
- **设置与个人内容。** 应用将设置保存在 `%APPDATA%\io.github.hexbench\config.json`，并可能将上一份配置保留在 `config.json.bak`。v0.1.3 的配置包含快捷语标题、正文和目标窗口设置，快捷语可能包含私人通信内容。v0.14.8 的配置可能包含文件夹路径、网址、钉住的便签文件名、显示器布局和录制的组合键。配置文件整体是可读的 JSON，请妥善保管。
- **v0.14.8 的文件与便签。** 应用会读取目录和缩略图以展示文件。Markdown 便签及图片保存在你选定的目录，默认是“文档”下的 `HexBench 收藏`。为按使用频率排序，配置目录中的 `usage.json` 会记录文件路径、打开次数和最近打开时间，最多保留 4,000 条。缩略图缓存和粘贴到文件对话框的图片可能保留在 `%LOCALAPPDATA%\io.github.hexbench` 下。
- **v0.14.8 之后的开发版。** 如果旧配置中仍有快捷语，应用会尝试在配置目录写入明文归档 `hexbench-phrases-v2.json`。归档失败时保留本机配置中的原字段。该开发版不会通过 WebDAV 上传此字段或归档。删除便签会保留图片。清理个人数据时请同时检查归档、备份、回收站和图片目录。
- **诊断信息。** 本地日志和诊断报告可能含有路径、设置、网址及错误详情。分享前请检查并隐去私人信息。公开发布到 GitHub 议题后，其他人也能看到这些内容。

### 可选的 WebDAV 同步

你自行选择服务器，并手动发起每次连接测试、上传或拉取。测试连接会联系服务器确认访问权限。上传会把配置快照写入指定目录的 `hexbench-config.json`，拉取会读取该文件并在本机应用设置。不使用这些操作时，HexBench 不会向 WebDAV 发送配置。

**服务器接收的内容。** 上传的 JSON 包含 WebDAV 地址和用户名，也可能包含上述个人内容与设置，包括 v0.1.3 的快捷语。上传前会清空已保存的密码字段。v0.14.8 的独立便签文件、图片、文件正文和 `usage.json` 不随配置上传。如果你选择了云盘目录，相应服务可能另行同步这些文件。

**凭据与传输。** HexBench 使用当前 Windows 用户的 DPAPI 保护 WebDAV 密码，将密文保存在 `config.json` 的 `sync.password` 字段。请求使用 HTTP Basic 认证，指定服务器会收到用于认证的凭据。请使用可信的 **HTTPS** 地址，避免在网址中写入密钥。使用明文 HTTP 会暴露传输中的凭据和内容。应用不会对上传至服务器存储的 JSON 另行加密。服务商或服务器管理员按其自身政策管理访问权限、日志、备份和保留期限。

### 更新、网页及其他连接

- v0.1.3 由用户手动检查更新。v0.14.8 还会在启动后不久及运行期间约每十分钟检查一次，并可能在后台下载更新。默认更新源是 [GitHub Releases](https://github.com/punwong/hexbench/releases)。配置的镜像和提供下载的主机也可能收到请求。请求会提供 IP 地址、访问时间、请求的资源和 HTTP 请求头等常规连接信息。更新检查不会发送快捷语、便签或配置文件。
- v0.14.8 添加或打开网站、获取网页标题或图标、显示 Markdown 外链图片时，可能访问对应站点。内置网页可能使用 Cookie 和本地存储，并接收你输入的信息。外部应用、网站、网络文件夹和同步服务按各自的政策处理数据。

### 保留、删除和联系

设置和用户文件会保留到被替换或删除。你可以在应用或存储目录中删除特定内容。如需重置本机数据，请先从托盘退出 HexBench，备份需要保留的内容，再检查 `%APPDATA%\io.github.hexbench` 和 `%LOCALAPPDATA%\io.github.hexbench` 下的配置、备份、日志、浏览器数据及缓存，删除不需要的文件，包括旧配置备份。崩溃日志也可能保留在 `%TEMP%\hexbench-panic.log`。便签、图片和其他用户文件需要在各自的目录中单独删除。卸载应用后仍可能留有数据。

停止使用同步操作即可停止 WebDAV 传输。要删除本机保存的凭据，请退出应用，清空配置中的 `sync.password` 并移除旧备份，或重置配置。也可以在服务商处撤销应用专用密码。远端的 `hexbench-config.json` 需要单独删除，请同时检查服务商的回收站、历史版本和备份政策。删除本机副本不会删除远端副本。

如有隐私问题，请[在 GitHub 联系维护者](https://github.com/punwong/hexbench/issues)。议题公开可见，请勿发布密码、私人文本或未脱敏的配置文件。
