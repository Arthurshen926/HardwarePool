# 音频自检与真实应用接入 — 2026-11-14

状态：实现、构建及 Windows 专项短测已完成；Android 新 APK 已经用户批准并
覆盖安装，正在完成两端人工验收。不要将本记录视为本轮全部验收通过。

## 实现

- 两端共享音频页加入 3 秒低幅度脉冲测试音与 5 秒 Windows 虚拟输入检查。
  必须先启动并授权对应 Route，自检不启动另一方向，不切换默认设备，不保存 PCM。
- Windows Node 拥有有限任务；取消、授权结束、Route 停止和断线会中止检查。
  操作 ID 去重，普通音频状态与自检通知独立排队，防止采集摘要覆盖自检请求。
- 结果区分 Android 新鲜采集摘要、Windows 捕获环计数增长、虚拟输入消费者
  取得样本、非静音信号和仍待确认的实际录音应用。样本交付不等于语音内容正常。
- Android 通过认证控制连接请求与接收结果，超时明确保持未验证；无新权限或
  前台服务声明。协议、授权边界见 ADR 1518。
- Windows 实机界面检查发现旧兼容演示 Route 的 metrics.simulated=false，
  会遮住真实扬声器状态。已要求资源本身非模拟且来自认证目录，并增加回归。
  该筛选只用于 Windows，不影响 Android 原生音频状态投影。

## 产物

- Android：`target/p1-audio-self-check-20261114/CapyIO-pairinglab-audio-self-check.apk`
  SHA-256 `0D92B4B2F0810C101009F7420F2E3E9757862E9B9224F721A1FE43FEF997A998`。
  包名 `dev.capyio.android.pairinglab`，签名 SHA-256
  `29307555e525e46a29150bb85d0b73e3fde7270865b215d07b5a95805cc41007`，与现有包一致。
  目标 TB323FU，开发连接 `100.110.59.35:35415`。已核对批准的哈希与设备，
  覆盖安装成功；用户已重新打开并确认新自检入口。
- Windows：`target/p1-audio-self-check-20261114/CapyIO-windows-audio-self-check.exe`
  SHA-256 `3FE772FFA3FD9C85902493A78F73BA5145911D89DEBF44E8483755C3A626E1C7`。
  已启动修订 `307d5e4-dirty-p1-audio-self-check-20261114`。
  最后 Windows 专用目录筛选修复不在 Android 包中；Android 不执行该投影代码。
  本轮没有部署驱动、服务或改变系统安全设置。

## 已有证据

证据目录：`test-results/p1-audio-self-check-20261114/`。

- Android assemblePairingLab、lintPairingLab 通过；capabilityCompositionTest
  340 断言、nativeLanContractTest 175 断言通过。
- 桌面基础回归 145 passed / 10 ignored；之后新增的音频专项为
  23 passed / 2 ignored，包括未授权拒绝、预取消和通知不被覆盖。
- 自检协议边界所在 audio_offer 测试 7 passed；control-link 既有 18 项通过。
- 共享前端 typecheck/build 通过；最终 Node 测试 120 passed。
  包括真实组件迟到响应、卸载、取消、SSR 禁用状态及结果展示。
- docs/manifests 验证与 diff 空白检查通过。
- 首次受限环境 protoc 启动出现系统 DLL 重定位错误（623），宿主编译通过；
  Windows 最终链接只有“创建导入库和对象”的 linker stdout warning，无编译错误。
- Windows 对旧 P0 Android 完成产品通路自检：测试音任务 action=4 自动结束；
  麦克风 captureSeen/windowsReceived/consumerReceived=true，signalDetected=false。
  这是静音样本交付证据，不记作非零语音验收。
- 两路立即取消均 action=6；重复相同操作 ID 未重播。停止 Route 后旧 ID 请求
  被拒绝，结果不再显示；断线后租约/自检为 0，重连不自动启动。
- Windows 页面可见新入口；修复后两方向选择真实平板，空闲时自检禁用。
  录音机已打开并在应用内选中 CapyIO 虚拟输入；没有更改系统默认设备。
  尚未新录制或回放测试录音，也未操作已有录音。
- 等待安装批准前，已通过 CapyIO 停止本轮音频；现场为
  `awaiting-install-idle.json`。

## 剩余验收

### 麦克风首次未检出与重建通路复验

- 用户确认 Android 发起的扬声器自检听到三次短音，短音听音通过。
- Android 发起的两次麦克风检查均收到 Windows 完成结果：
  captureSeen/windowsReceived/consumerReceived=true，signalDetected=false。
  用户复查时表示 Android 采集电平始终为 0；不能记作麦克风语音通过。
- `speech-retry-observations.jsonl` 的 430 条采样中存在少量短暂非零源电平，
  最高 173/1000；该记录开始时第二次检查已经完成，不能将这些电平归入
  该检查的 5 秒窗口，也不能据此否定用户在检查期间的观察。
- 只读 Android 音频诊断显示内置 bottom 麦克风、48 kHz 单声道 PCM16、
  CapyIO 录音客户端 active 且 silenced=false，系统 mute 标志为 false。
  这些状态不证明语音内容已正常采集。
- 额外通过 CapyIO 同步执行一次短音与麦克风检查，源电平最高 1/1000，
  Windows 仍未检出非静音信号；低幅短音对照不能证明语音链路通过。
  证据：`tone-microphone-overlap.json`。
- 已通过产品停止两路音频，确认两路 stopped、租约/电平/自检均为 0，
  证据：`source-diagnostic-idle.json`。
- 用户随后确认平板自带录音机可以清楚录到说话，并回到 CapyIO。重新建立
  仅麦克风通路后，用户确认电平变化、自检通过；同一请求
  `806b8bfa-93c2-4930-a955-ba2727ba11fc` 的四项检查全部为 true，
  完成时源电平 93/1000。证据：`restarted-mic-observations.jsonl`。
  这证明新通路可恢复语音，不能解释或抹去此前失败；根因仍未确定，
  没有以猜测修改采集源、系统权限或驱动。
- 新 APK 在场的麦克风自检取消收到 action=6；取消不停止原 Route。
  证据：`new-apk-mic-cancel.json`。
- Windows 录音机已在应用内确认 CapyIO 输入，创建并停止约 34 秒的新
  “录音 (6)”。其可见波形近乎平直，尚待确认用户说话是否覆盖录音窗口，
  不记作真实录音应用语音验收通过。未回放或修改既有录音。
- 新 APK 在场时，在麦克风检查运行中断开产品连接，旧 Route stopped，
  租约、采集电平和可见自检均清理为 0；随后通过同一已配对地址重连，
  两路音频没有自动启动。证据：`new-apk-disconnect.json`、
  `new-apk-reconnect-idle.json`。本次停留在已重连、音频停止状态。

1. 已完成安装和重新打开；认证目录确认平板报告本轮 p1-audio-self-check 修订。
2. 从 Android 发起自检，核对两端结果、听到三次短音与自动结束、说话时非零信号。
3. 验证新请求、取消、停止/断线及重连不自动启动，旧结果不覆盖新通路。
4. 用户已选本机“录音机”作为真实应用：完成短录音与输入/声音确认；检查窄屏和
   键盘操作。内置端点自检不能代替此项。

长稳、睡眠唤醒、相机仍不在本轮范围。
