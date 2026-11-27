# Android / Windows 音频启动顺序与失败恢复验收

日期：2026-11-13 至 2026-11-14。范围：用户指定的两项 P0 与短时实机回归。
未执行长稳、睡眠唤醒、相机测试，也未提交或发布代码。

## 变更与部署

- Render APO 在非实时线程每 250 ms 重试打开尚不存在的共享环；完整初始化后
  通过原子发布供音频回调使用。Unlock 取消并等待重试回调退出，再释放映射。
  音频回调不打开映射、不创建定时器、不等待锁或线程。
- 认证 RouteStatus 增加可选、有界的音频失败信息。接收端验证 Session、Route
  与端点绑定后保留原因；清理资源不再提前丢掉具体失败。
- 两端共用失败展示及“重试此路音频”入口。重试创建新 Route，继续走软件授权；
  新一次成功使用并停止后，不重新显示旧 Route 的失败。重连不自动启动音频。
- 协议及边界决策见 [ADR 1517](adr/1517-audio-start-order-and-failures.md)。

用户分别批准 APK 覆盖安装及 Windows 实验签名、APO 安装和必要回滚。
Android 为 TB323FU 的 `dev.capyio.android.pairinglab`，保留数据、配对和权限。
Windows 为 ADR 0029 指定的 `DESKTOP-AT8EVE9`，本轮仅升级 Render APO，未更换
内核驱动、变更启动安全策略、安装新证书或重启。安装后设备 OK，音频相关服务 Running。

| 产物 | SHA-256 |
| --- | --- |
| `target/p0-audio-recovery-20261113/CapyIO-pairinglab-p0-audio-recovery.apk` | `89316ACBAFE99E7C1357D3F9FC10D49B51A895BC31ED8C66AA4DD6E19A843E9B` |
| `target/p0-audio-recovery-20261113/CapyIO-windows-p0-audio-recovery.exe` | `1AC07A7D8AC74C42E7816BC44C9059D7D8C7E70F7A8CDA074C4C556FB624020E` |
| 已签名 `apo-package/CapyIORenderAPO.dll`（同一产物目录） | `C5B0EACD3436B2C77F1A024C0FA5E0DFDD56A942DDD4934918A50B9840CC40AA` |

Windows 应用修订为 `307d5e4-dirty-p0-audio-recovery-20261113`。
已安装 APO 为 **21.86.0.1 / oem58.inf**，替换 21.85.0.1。
宿主 Windows 11 Pro build 26200 x64；MSVC 14.44.35207、SDK/WDK 10.0.26100.0，
APO 构建配置 Release/x64，项目 `drivers/windows-audio/sysvad/APO/SwapAPO/SwapAPO.vcxproj`。
先以 SignMode=Off 编译，批准后使用既有实验签名证书生成签名包。
签名初次因证书存储选择及 Inf2Cat 日期校验失败；指定机器 My 存储、
Inf2Cat `/uselocaltime` 后成功，最终签名哈希和安装结果另有记录。

部署证据位于同一产物目录：`apo-preflight.json`、`apo-deployment-manifest.json`、
`apo-signed-hashes.json`、`apo-deployment-result.json` 及 Sign/Install transcript。
旧包位于 `apo-rollback/`；经用户批准的回滚入口为
`target/p0-audio-recovery-20261113/deploy-apo.ps1 -Mode Rollback`。
本轮未执行回滚或卸载，因此不把它们记作实测通过；未运行 Driver Verifier。

## 已执行检查

| 检查 | 结果 |
| --- | --- |
| `cargo test --offline -p capyio-protocol -p capyio-control-link` | 通过，含失败信息边界与往返校验 |
| `cargo test --offline -p capyio-desktop --features tauri/custom-protocol --lib` | 145 通过、10 忽略 |
| Android assemblePairingLab / lintPairingLab / capabilityCompositionTest / nativeLanContractTest | 通过；合同分别 340 / 175 断言 |
| 前端 typecheck / build；`node --test scripts/*.test.mjs` | 通过；115 项测试 |
| `target/p0-audio-recovery-20261113/test-render-attach.cmd` | 通过；映射晚到、并发写入、50 轮取消重试与销毁 |
| APO Release/x64 编译、实验签名与安装 | 通过；安装设备和服务状态正常 |
| docs / manifests 验证及 `git diff --check` | 通过 |

未以这些专项结果代替全仓 CI 或长期稳定性结论。

## 短时实机结果

所有连接和音频操作均经 CapyIO 认证连接及正常资源授权。ADB 仅用于开发与已批准安装。
Windows 使用真实虚拟端点播放和采集消费者，不以仅有 Route Active 代替声音确认。

1. CapyIO 先启动、Windows 应用后启动；反向启动顺序：两轮通过。
2. 同一个 Windows 播放和采集应用持续运行，CapyIO 连续三轮启停：通过。
   每轮检查双向媒体状态、独立停止、重复停止及 Route/租约/电平清理。
3. Wi-Fi 经中间 NAT 暴露不支持的公网来源：双方保留同一个地址协商失败原因，
   音频清理后控制连接仍在。用户确认两端显示可信局域网/Tailscale 处理提示及重试按钮。
4. 恢复 Tailscale 后未自动启动音频，租约为 0。用户在平板分别重试后，确认
   平板出声、说话时电平变化、旧失败提示消失。
5. 两分钟消费者运行记录 5,761,440 个单声道 48 kHz 采集样本；状态采样中有 8 次
   双路同时 Active。该计数证明回调交付，不单独证明语音内容；Windows 抽样电平均为 0，
   说话电平变化以用户观察为证，不把静音电平记作非零音频证据。
6. 用户最初报告“底噪”，随后确认只有稳定单音且停止后消失，与工具产生的持续
   440 Hz 测试音一致；没有据此认定存在额外底噪，也未进行音质或噪声底定量测量。
7. 测试程序结束后原两路均 Stopped。收尾核查发现另一个新 Route ID 的扬声器请求
   处于 Active，已通过 CapyIO 停止；不是原 Route 停止状态被覆写。最终再次核对
   两路活动音频、租约、电平均为 0，认证连接保持可用。未将中途核查记作通过。

机器证据目录：`test-results/p0-audio-recovery-20261113/`，包括
`start-order/result.json`、`continuous-player/result.json`、`failure-ui-review.json`、
`before-user-retry.json`、`user-retry-samples.json`、`user-capture.log`、
`user-retry-final.json`、`after-user-stop.json`、`windows-environment.json`。
收尾中间观测为 `final-state.json`，停止新请求后的最终结果为 `final-state-clean.json`。
人工确认记录在 `acceptance.json`，与自动观测分列。

## 文件范围与限制

本轮主要代码：RenderRing `.h/.cpp` 与 `render-attach-test.cpp`；
`capyio-protocol` codec/exports/test、`capyio-control-link`；
桌面 `native_audio_route.rs`、`route_status_inbox.rs`、快照排序；
Android JNI `audio_use.rs`、`AndroidAudioUseModule.java`；
共享 `AudioUsePanel.vue`、`windows-audio-experience.ts` 及 `audio_daily.test.mjs`。
同时更新控制 proto、协议/测试/IPC 文档和第三方修改记录。
工作区还有此前任务的未提交变更，本报告不将其归作本轮修改。

仍待后续：长稳、Windows 睡眠唤醒、第二条受支持 IPv4 路径的完整双向媒体迁移，
以及更广应用/音质兼容性。当前 Wi-Fi 路径的拒绝行为已验证，不等于该路径媒体通过。
