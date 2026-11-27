# 常用设备与单设备重试

Windows 和 Android 的「远程资源」页显示已配对设备。卡片显示认证和目录同步进度，区分上次连接失败、配对或凭据问题、手动断开、缺少地址和原因尚未确认的断开。配对列表读取失败时可重新读取。

自动连接沿用既有发现、认证地址回退和冷却规则。手动重试指定一个节点，可立即尝试该节点，并保留既有身份校验。Android 使用本次拨号的目标节点确认认证和目录同步，再保存成功地址。连接入口只调用控制连接接口，音频仍由资源面板单独启动。

## 回归记录

- 共享界面构建通过，114 项 Node 测试通过。专项覆盖了卡片状态、失败详情、只选择指定设备重试、拒绝已吊销设备和自动连接冷却。
- Windows P1 已构建并启动。实际界面同时显示 TB323FU 已连接、旧 Lenovo Y700 配对记录离线并暂停自动重试。
- Windows P1 与 Android r8c 做了短时产品接口回归。平板离线时指定同一节点拨号到错误端口，收到 TLS 失败。使用正确控制端口重连后，认证连接数从 0 变为 1，资源目录完成同步。三秒后连接仍在，两路实际音频保持停止，电平记录为零。证据在 `test-results/p1-frequent-devices-windows-short.json`。
- Android P1 的 `assemblePairingLab` 和 `lintPairingLab` 通过。经用户批准已覆盖安装到 TB323FU，平板上实际安装的 APK 哈希与归档一致。安装记录在 `test-results/p1-frequent-devices-android-install.log`。
- Android P1 实机短测通过。用户从「常用设备」首次连接 Windows。关闭监听并断开该设备后，用户在同一卡片重试并看到「连接超时」，安卓控制日志也记录了超时。恢复监听后，用户再次点击「重试此设备」，卡片显示已连接，麦克风和扬声器均显示未使用。
- Windows 快照确认平板运行 P1，认证连接数为 1，资源目录同步成功，准备中、启动中、运行中或停止中的实际音频通路为 0，电平记录为 0。验收结束时，指定平板的 Windows 入站监听保持开启。证据在 `test-results/p1-frequent-devices-android-short.json`。

## 构建产物

- `target/p1-frequent-devices-20261113/CapyIO-windows-p1-frequent-devices.exe`，SHA-256 `D69696DFC43E90D5DE24EBCEF2316ABCB11E4EFE850836028F8C9CC5CEECAB1A`。
- `target/p1-frequent-devices-20261113/CapyIO-pairinglab-p1-frequent-devices.apk`，SHA-256 `FA9D448FC64CFC9CF7D1D44525C8C3E2BC8D10B17FA6C855E8784BED45992BE2`。签名与 r8c 一致。

长稳及睡眠唤醒按用户要求暂缓。
