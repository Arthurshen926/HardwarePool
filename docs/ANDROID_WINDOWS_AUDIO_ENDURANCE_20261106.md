# 双向音频长稳与生命周期测试记录（2026-11-06）

状态：按用户要求停止本轮；未执行项目保留待验证。

## 结果与证据范围

| 项目 | 结论 | 证据 |
| --- | --- | --- |
| Android 锁屏/解锁 10 次 | 通过（用户实测确认） | 用户确认完成 10 次、无问题，并明确要求停止补录；自动记录完整覆盖 1 次锁屏内双向媒体增长、原 Route/generation 不变，其余次数按用户确认记录 |
| Windows 锁屏/解锁 | 待验证 | 尚未执行 |
| Windows S3 睡眠/唤醒恢复 | 待验证 | 只读确认系统支持 S3，尚未执行睡眠测试 |
| 双向音频连续 2 小时长稳 | 待验证 | 未执行专门的两小时长稳；准备和锁屏期间的运行不代替该项验收 |

本报告不把用户确认写成自动完整覆盖，也不把未执行项目归为通过。
前一轮已完成的 20 轮启停、4 次应用级重连、真实网络恢复及权限提示复验，见
[音频回归记录](ANDROID_WINDOWS_AUDIO_REGRESSION_20261106.md)。

## 基线与执行情况

- Android：TB323FU / Android 16；当前 `dev.capyio.android.pairinglab` r6。
- APK SHA-256：`F16BC483B7473C4159387A737921CE8E2E90E3737BFD59F276A950EBAD4DB24E`。
- Windows EXE SHA-256：`2FDEA8A2C14B3248DCAD8FC552C41062864B9614FF96CC7EBA4FDD2E938ABD6B`。
- Broker 服务基线、Windows 版本、电源能力和消费者哈希已留证；未修改电源设置、驱动或服务配置。
- 两路音频通过 CapyIO 自身连接和授权进入 Active，普通 Windows 消费者负责播放测试音、读取虚拟麦克风。只保存计数/状态，没有保存音视频内容。
- ADB 仅用于开发连接、只读日志/资源/电源状态和 JDWP 字段观测；没有用 ADB 执行锁屏、睡眠或直接硬件音频操作，没有以调试连接代替产品媒体通路。
- 首版观测器完整记录第 1 次锁屏，随后因未取得足够的锁屏内采样停止。该结果是观测覆盖不足，不据此判定产品锁屏失败。
- 观测器改为持续只读字段采样，避免每次启动 JVM/附加调试器的开销。补录按用户要求取消；原始记录保留，未覆写为自动通过。
- 本轮未修改产品代码。新增的是本地观测脚本/开发探针与本报告。

## 清理与保留材料

停止测试后，已通过产品 API 停止本轮两路音频，终止经 PID、路径及启动时间核对的自有消费者和计数探针，移除本次 JDWP 转发。产品本身保持可用。

本地证据目录：`test-results/audio-endurance-20261106/`（忽略目录）。

- `artifact-hashes.json`、`windows-version.json`、`service-baseline.json`、`power-capabilities.txt`：基线。
- `android-lock-before.json`、`android-lock-meter-before.json`、`android-lock-cycles.jsonl`：开始状态与完整记录的 1 次锁屏。
- `android-lock-run.log`、`android-lock-result.json`：原观测不足的失败记录。
- `android-lock-supplement-run.log`、`android-meter-stream.jsonl`：补录过程与只读开发计数；补录取消，不作完整自动验收依据。
- `acceptance-status.json`：区分用户确认与自动覆盖的结论。
- `last-cleanup.json`：最后的产品状态。

主要执行入口为本地 `common.ps1`、`lock-cycles.ps1`、`AudioMeter.java` 与 `AudioMeterStream.java`。它们是开发观测工具，不属于产品依赖。后续恢复测试时应重新核对设备/进程、构建哈希和连接，重新建立基线。
