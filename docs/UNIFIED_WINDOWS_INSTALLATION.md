# CapyIO 统一 Windows 本地 Alpha 安装

此入口管理应用、后台服务、系统摄像头 COM 注册；安装到 Program Files 的独立版本目录。
安装前从 CapyIO 菜单退出节点。启动安装器后确认 UAC，安装结束从开始菜单启动应用。
配对、账号设置和 Android 权限不变；不自动运行 APK 安装。

检查及安装均按原始 SID 读取安装目录的 DACL。Users 和应用程序包组可以保留读取、执行及继承权限。向受信主体以外的 SID 授予写入、删除、改权限或取得所有权会终止操作。中文 Windows 可以直接从程序包目录运行 `manage_windows_installation.ps1 -Mode Check` 检查现有目录。[ADR 1610](adr/1610-android-accessibility-kvm-and-installer-sid-acl.md)

## 当前适用范围

本机必须已有健康的 CapyIO 音频驱动、Render APO 与 VHF 触控板驱动。
缺少时安装在系统配置变更前停止，并列明缺失组件。本地现有驱动未形成可供默认安全策略
新机器使用的生产签名交付合同，所以本包不冒充驱动完整安装器，不修改 Secure Boot、
测试签名、证书信任或启动配置。M0/M1 期间 Windows 显示引擎不可用。

## 状态、升级、回滚

开始菜单提供检查安装状态、回滚上一个版本和恢复安装前系统配置。
升级保留服务账户及启动方式。v2 安装器将输入控制、显示器控制、音频路由和相机分配四个 Broker 接口绑定到安装发起账号的 SID。
Broker 从受保护的版本目录校验原生音频 worker 的 SHA-256，收到已验证的 Route 请求才启动对应方向。SCM 在所有已配置的监听器就绪后报告 Running。旧版完整 ImagePath 记录在回滚日志中。[ADR 1600](adr/1600-v2-personal-mesh-baseline-and-legacy-purge.md)

配置切换失败自动恢复原服务与摄像头注册。回滚恢复上一版，恢复安装前配置会撤销本安装器
创建的服务/COM 配置，或恢复原实验部署。版本文件保留作恢复缓存，不删除配对数据。
可选显示配置的外部文件不迁移、不删除。此行为不是磁盘彻底清理。

受保护的 `Program Files/CapyIO/installation.json` 记录活动版本与回滚历史。
更新或恢复摄像头 `InprocServer32` 注册后，安装器会停止运行中的 `FrameServer` 服务以卸载旧版缓存 DLL。
安装器不会覆盖运行中的 Node；关闭窗口不等于退出 Node。 [ADR 1614](adr/1614-camera-multiclient-ptp-125hz-imu-orientation-and-multimonitor-kvm.md)

## 构建与验证

构建当前前端、Desktop（custom-protocol）和 Windows workers / camera MF library 后运行
`scripts/build_unified_windows_installer.ps1`。输出 `target/unified-windows/<build>/`，包含
安装器、哈希清单、原始 payload 和构建结果。传入 `-BinaryDirectory` 可指定构建目录，传入 `-PayloadDirectory` 可只生成安装目录和清单。`manage_windows_installation.ps1 -Mode Check`
只读检查本机组件。普通用户运行 Install / Rollback / Remove 会进行一次 UAC 提升；
Launch 始终使用原用户身份。

哈希是完整性记录，不是发行者签名。此包不用于公开发布。构建成功不代表安装或新机验收通过。


## 可选的新机器驱动自动安装（ADR 1513）

构建入口现支持 `-SignedDriverBundle <目录>`，将完整、通过清单验证的签名驱动作为可选
payload 接入同一安装流程。未提供时仍执行原有前置检查，不声称包含驱动。
新机器创建两种固定 Root 设备，APO 随音频设备枚举；重启请求返回 3010，并要求手动
重启后继续。健康的现有驱动保持不变，部分损坏安装不自动修复。失败日志及本次创建的
设备清理有独立记录；Driver Store 包和成功安装的驱动不随应用回滚/Remove 删除。

目前没有可用的微软签名输入，因此尚未执行这条真实安装路径。
所需材料、输入模板和验证边界见 [签名交接清单](WINDOWS_DRIVER_SIGNING_HANDOFF.md)。

## Wave 5A 本地实验音频升级

ADR 1612 接受 `local-lab-test-signed` 清单用于 ADR 0029 指定的
`DESKTOP-AT8EVE9` 健康现有安装。清单固定实验签名者并校验文件哈希。
此路径允许仅包含 audio-apo、audio-extension 和 audio-base 的清单，
已安装且健康的 VHF 触控板继续提供输入。若清单带有触控板包，也会校验
其现有签名。

在经单独批准的提升权限 `manage_windows_installation.ps1 -Mode Install`
中，先检查现有音频包排名：若三类音频角色的已绑定/在库驱动包与待装包（含 INF、CAT 与 `.sys`/`.dll`）完全一致，则跳过驱动阶段实现应用与服务/COM 纯软件升级；否则将原 INF、CAT 和相关二进制备份至受保护的版本目录，
并在 `before-install.json` 写入原包和文件哈希。安装只更新三个音频角色（允许候选包已预置于 Driver Store 但尚未绑定的情况），
按依赖顺序临时停止并恢复 AudioEndpointBuilder、Audiosrv 及其运行中的依赖服务。排名更高的现有包会阻止升级。
`-Mode Rollback` 使用该记录恢复原音频包和上一版应用配置。部署前按 ADR 0029
验证恢复路径与确切目标。[ADR 1612](adr/1612-microphone-modes-audio-anti-jitter-and-ergonomic-hub.md)
