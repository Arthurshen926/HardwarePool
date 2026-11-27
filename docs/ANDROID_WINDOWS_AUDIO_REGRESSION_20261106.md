# Android–Windows 连接与音频回归（2026-11-06）

状态：本轮验收完成。r6 软件检查、20 轮实机双向启停、4 次应用级断连恢复、一次真实网络中断恢复及权限不足提示/恢复复验通过。

## 当前验收结果（r6）

- 实际运行包：`dev.capyio.android.pairinglab`，`0.5.24-alpha.1-pairing-lab` / code 36；用户按精确哈希批准安装并重新打开。
- APK：`target/android-windows-audio-20261106/CapyIO-pairinglab-audio-r6.apk`，SHA-256 `F16BC483B7473C4159387A737921CE8E2E90E3737BFD59F276A950EBAD4DB24E`。
- Windows：本报告列出的 `2FDEA8A2…38ABD6B` 候选程序；实际运行文件与归档哈希一致。
- 连续 20 轮双向真实媒体启动通过，共 40 条不同音频 Route；每轮两端工作进程/对端媒体确认齐全，麦克风本机帧计数超过对应 baseline。
- 非断连轮交替执行独立停止与重复停止；每 5 轮在双向 Active 时执行产品断开、清理检查、重新连接，共 4 次；没有自动恢复旧音频授权或旧 Route。
- 结果与逐轮证据：`duplex-r6-20261106-140023/result.json`、`active.jsonl`、`r6-media-audit.json`、`duplex-r6-run.log`。审计为 passed=true、cycles=20、disconnects=4、roundsWithMediaEvidence=20。
- 用户手动关闭平板 Wi-Fi 后，两条音频 Route 终止、租约释放；恢复网络并重新认证后，没有自动启动旧音频。重新申请创建两条不同的新 Route，均 Active；两端媒体确认及麦克风新帧增长审计通过。
- r6 构建、lintPairingLab、音频 peer 33 cases、音频 node 46 assertions、生命周期 40 assertions、原生 LAN 175 assertions 通过；仓库结构、文档追踪与 diff 空白检查通过。前文失败轮次全部保留，没有合并或隐去。
- 用户在系统 UI 临时拒绝录音权限、重开软件；产品申请后，用户确认新提示清楚，包含系统权限说明和设置路径。用户恢复权限后，再次申请并通过普通 Windows 消费者验证麦克风 Active。本轮未通过 ADB 撤销/授予权限。
- 所有测试结束后，相关真实音频 Route 无 Starting/Active/Stopping，相关租约为 0，自有消费者已清理。证据汇总为 `r6-acceptance.json`；网络与权限细项见 `network-*.json`、`permission-restored-*.json`、`final-cleanup.json`。

这些结果仅覆盖本机已配置服务与这台平板前台运行；不外推任意设备、长稳、锁屏或睡眠。

### 本次继续推进的主要文件与命令

- `platform/android/app/src/main/java/dev/capyio/android/MicrophoneSourceAdapter.java`：generation/worker/recorder 的一致性、显式停止完成通知。
- `platform/android/app/src/main/java/dev/capyio/android/AndroidAudioUseModule.java`：等待异步停止、缺少系统录音权限的专用上报。
- `platform/android/app/src/main/java/dev/capyio/android/AudioNodeService.java`：主线程上的有限失败码诊断。
- `platform/android/capyio-jni/src/android_ffi/audio_use.rs`：系统录音权限缺失的明确用户提示。
- `platform/android/node-contract/src/contractTest/java/dev/capyio/android/contract/AudioNodeContractTest.java`：停止与失败交错、失败保留、拒绝旧回调的合同回归。
- 本报告及本地忽略目录中的 `run-duplex-r2.ps1`、`network-r5.ps1`、只读开发诊断工具；本地脚本名称保留最初版本，验收以 RunLabel=r6 和当前已安装哈希为准。

主要验证命令：

```text
platform/android/gradlew.bat -p platform/android :app:assemblePairingLab :app:lintPairingLab :app:audioPeerContractTest :node-contract:check -PcapyioGameStreamStageRoot=target/android-moonlight-unified --offline --console=plain
cargo fmt --all -- --check
python scripts/validate_repository.py
python scripts/validate_repository.py --validate-docs
git diff --check
test-results/android-windows-audio-20261106/run-duplex-r2.ps1 -Cycles 20 -RunLabel r6
test-results/android-windows-audio-20261106/network-r5.ps1 -Phase Prepare|ObserveLoss|Resume|Cleanup
```

最后一行表示依次执行四个 Phase，不是 PowerShell 管道。实机操作均通过产品 Node API 和普通 Windows 音频消费者；ADB 仅用于获批部署及开发诊断。

## 新版统一与快速循环复验

用户批准后，已将实际使用的 `dev.capyio.android.pairinglab` 更新到
`0.5.24-alpha.1-pairing-lab` / versionCode 36，保留现有配对与录音权限。
实际运行 PID 与包名已只读核对，产品仍通过 43193 完成连接。
r2 APK SHA-256：`96B6340C35D0EC7FA1F2B6CED41FD028823328FB6BD001A9E384F74A569CB6F7`。

r2 新增系统录音权限不足的专用失败提示，明确尚未录音、系统设置路径，
以及 CapyIO 资源允许不能代替系统权限；不修改任何权限或服务声明。
音频合同 33 cases、连接恢复、配对导入测试通过，ARM64 JNI 与完整实验包构建通过。

首次新版快速双向循环：前三轮通过，两方向均 Active 且每轮有两条媒体观测，
麦克风本机计数均超过各自 baseline；第 4 轮未能进入双向 Starting/Active，
因此整轮失败，结果保留，不声称 20 轮通过。
证据：`duplex-r2-20261106-133631/`、`duplex-r2-run.log`。

检查发现 MicrophoneSourceAdapter 的旧 worker 在发布 worker=null 后，才读取共享
completionGeneration 报告 onStopped。新 worker 可在这个间隙启动并替换 generation，
造成旧完成回调误用新 token。r3 修复在同一锁内先捕获旧 worker 的停止 token，
再公布空闲 slot；延迟回调仍使用捕获的旧 token。
竞态与实机失败的因果关联仍需修复后压力复验确认。该适配器依赖 Android AudioRecord，
本轮不能在普通 JVM 上直接运行完整 worker；使用 Android 构建/已有 generation 合同测试与
实机快速循环验证，不用只匹配源码文本的测试冒充并发验证。

r3 APK SHA-256：`C21D4915BC7E25D6D9F093B369820267CD822CA06EDF0E0FB31B69EEFA53F235`。
用户按精确哈希批准后已覆盖安装，安装返回 Success；音频/生命周期合同与
lintPairingLab 均通过。等待重新打开应用后从零开始新版多轮回归。

r3 实机压力结果：6 轮通过，完成 1 次应用级断连重连；第 7 轮未进入双向
Active，整轮仍为失败。证据 `duplex-r3-20261106-134101/`，未把旧轮次合并计数。
进一步修复：新申请在硬件 STOPPING 时等待异步清理而不误判为其他音频占用；
发送失败回调在核对 generation 的同一锁内捕获 recorder，避免锁外重新读取到
新录音器。新增主线程上的有限失败码诊断，不在音频回调线程输出普通日志。
r4b 构建、音频/生命周期合同与 lint 通过，用户已批准安装，
APK SHA-256：`58DE98D6ED40FF7491AB6B41326140BBBF7AD9D537F9D815D89833D2290A49A2`。
尚待 r4b 从零完成实机压力与网络中断复验，不提前记为通过。

r4b 首轮压力：7 轮通过、1 次应用级断连；第 8 轮麦克风 Starting 未转 Active。
随后诊断运行可再次复现卡住，均保留失败结果：`duplex-r4b-20261106-134622/`、
`duplex-r4b-diagnostic-20261106-134844/`。未把这些局部通过合并为完整通过。

只读 JDWP 现场（`jdwp-audio-state.log`）明确观察到 microphone worker=null、
recorder=null、activeGeneration=0，而控制器仍 STOPPING / generation=14。
因此不是“尚有旧硬件线程正在清理”，而是停止完成通知丢失。
stop() 之前没有与 worker 最终完成使用同一锁：可在旧 worker 捕获旧 token 后，
写入新 stop token，同时把尚未完全公布的 worker 当作仍存在而不主动完成；
旧回调又因 token 过期被控制器拒绝，造成永久 STOPPING。
r5 将 stop token 写入和 worker 是否已完成的观察放进同一个临界区，
已完成时由 stop() 报告本次 token，未完成时由 worker 捕获该 token 后报告。
调试器只读查看目标应用线程/字段，未调用应用方法；JDWP 转发不承载产品媒体，
检查完清除。诊断运行不计入验收循环。

r5 实机结果：11 轮通过、2 次应用级重连；第 12 轮仍未达到双向 Active，
保留 `duplex-r5-20261106-135539/`。继续检查发现采集 finally 在媒体失败时完全
跳过 onStopped，而显式 Stop 撤销 guard 本身可以产生 LAN_ROUTE_ENDED；
旧 start generation 的失败回调会被 STOPPING 控制器拒绝，最后又缺少 stop token
完成回调，仍可造成永久 STOPPING。r6 在采集线程退出时始终发送其捕获的停止
token，控制器只在对应 STOPPING 时接受；FAILED 不会被误清除。
新增控制器合同测试覆盖 Stop 与旧媒体失败并发、普通 FAILED 保留诊断、
新一代启动拒绝旧完成三种顺序。构建、音频/生命周期合同、lint 通过。
r6 候选 SHA-256：`F16BC483B7473C4159387A737921CE8E2E90E3737BFD59F276A950EBAD4DB24E`。

## 实机版本核对更正

后续排查发现，实机连接实际来自同时安装的 `dev.capyio.android.pairinglab`，
版本 `0.5.23-dev-pairing-lab` / versionCode 35，2026-10-01 更新。
已批准安装的新包是 `dev.capyio.android`，安装成功，但当时未运行。
因此下面已记录的产品连接及扬声器实机证据属于旧实验包，不能作为新 Android 包的验收。
此前只核对默认包名、未核对实际连接进程，是本轮版本核对遗漏。

用户已确认扬声器正常。实验包系统 `RECORD_AUDIO` 权限只读核对为 granted=false，
这是当前麦克风立即失败的明确前置条件缺失。等待用户通过系统 UI 允许权限后复验；
未通过 ADB 修改权限。实验包没有弹出资源申请不等于系统录音权限已授予。

用户随后确认“允许权限后已恢复”。产品状态核对麦克风与扬声器同时 Active；
麦克风诊断 workerReady=true、peerMediaObserved=true，localFrames baseline=0、observed=16320。
本轮继续完成一次真实独立启停回归：停止麦克风，扬声器保持 Active；
重新申请麦克风并打开 Windows 普通消费者后，新 Route
`785b281e-6097-43a4-92f0-ee390b270c04` 进入 Active，消费者 10 秒计数 480000 个采样；
停止扬声器，麦克风仍 Active。随后停止测试麦克风并核对租约清理。
这证明当前实验包在系统权限满足后可完成该轮双向启停，仍不作为新版 Android 包、
20 轮实机循环、断线恢复或长时间稳定性的验收。

后续应统一实际使用的包名/版本，并改善系统麦克风权限缺失时的明确提示。
当前实验包的泛化错误未引导用户区分系统录音权限与 CapyIO 资源授权。
证据见 `after-microphone-permission*.json`、`independent-mic-stop.json`、
`restarted-duplex*.json`、`independent-speaker-stop.json`、`duplex-test-cleanup.json`。

## 版本与范围

- 基线 HEAD：`307d5e4`，已有大量未提交开发内容；本轮保留原有改动。
- 平板：TB323FU，原安装版本 `0.5.24-alpha.1` / versionCode 36，2026-10-04 更新。
- 原 APK SHA-256：`B51F3652C49C8C1C1EBA50109ACB9B5DA7A56765EBE3B4E7DC0501C13F30D91B`。
- 本轮完整 APK SHA-256：`B986BE4963152F619BCEAA46DF2D85FDDA9AD7AE0828934593DE8603C84FD1E4`。
- Windows EXE SHA-256：`2FDEA8A2C14B3248DCAD8FC552C41062864B9614FF96CC7EBA4FDD2E938ABD6B`。
- 两端候选构建标识：`307d5e4-dirty-audio-20261106`。同版本号不表示二进制相同。
- 用户单独批准后已覆盖安装上述 APK，签名与原包一致，安装返回 Success。
- ADB 仅用于开发版本核对、包备份和已批准安装。实机连接及音频生命周期走 CapyIO 自身控制端口 43193；未使用 ADB 转发代替产品通路。

## 修改

1. Android 已授权但尚未启动的音频申请现在可以取消。沿用 Core 的 metadata prepare → stop 路径，不调用 begin_start，不打开硬件；已过期的申请保留失效原因并终止。对端停止也复用该逻辑。
2. 自动连接遇到证书、配对目录或凭据错误时暂停该设备重试，不再继续尝试缓存地址；临时网络错误仍可使用同身份、不同地址的缓存回退。
3. Windows 麦克风工作进程启动且 Android 报告媒体后，可等待 Windows 录音应用打开虚拟端点。等待仍受有限授权、租约和服务监督约束，不能据此进入 Active。扬声器继续支持等待播放输入。
4. 服务清理失败不再显示“已清理”；Android 和 Windows 补充准备/等待媒体的实际含义及应用操作提示。
5. Android 总检查入口纳入已有 controlRecoveryContractTest、pairingImportContractTest。
6. 完整仓库检查发现 11 个已有文件不符合 LF 要求；仅规范换行，原件保留在本地证据目录。

## 软件验证

- 已先以原取消逻辑复现失败：预期 Stopped，实际 Draft；修复后相关 4 项测试通过。
- 20 轮双向 Route 的启动、交替独立停止、重复停止和重新申请纯软件测试通过。该测试不代表 20 轮实机音频通过。
- `cargo xtask alpha-check` 通过：Rust fmt/check/严格 Clippy、workspace tests、文档追踪、manifest、Adapter smoke、仓库结构、Python 工具测试、前端构建、98 项 Node 测试及 Android capyioCheck。
- 另行执行 Android 控制恢复与配对导入测试，通过拒绝/重试/EOF/清理及冲突/回滚/重放检查。
- Windows 自包含资源构建、Android verifyIntegratedDebugApk / verifyGameStreamDebugApk 通过。
- 首次沙箱编译因 protoc.exe 系统 DLL 重定位失败；正常宿主环境编译成功。首次 alpha-check 因上述已有换行问题停止，修正后完整重跑通过。

## 实机进度与待验

- 产品连接成功：现有 TB323FU 配对身份完成认证和目录同步；旧 Lenovo Y700 记录显示连接问题，未覆盖其证书。
- 平板扬声器 Route `2256a155-39dc-4b52-a1b0-4be4c8786c3d` 在普通 Windows waveOut 消费者播放 15 秒低幅测试音后进入 Active；诊断 workerReady=true、peerMediaObserved=true。播放程序正常结束，听音结论等待用户确认。随后通过产品 API 停止并检查清理。
- 用户已通过软件发布麦克风。麦克风本次申请未保持运行，观察时为 Stopped，尚待核对平板授权或错误提示。Windows 普通捕获消费者 20 秒读到 960000 个单声道 48000Hz 采样，只证明端点可读，不能证明来自该 Route，不记为麦克风通过。
- 待验：两种应用启动顺序、实际听音/录音、双向同时运行及独立停止、多轮重启、断连后重新连接与重新授权。锁屏/睡眠、长稳及任意设备兼容性未验收。

证据目录：`test-results/android-windows-audio-20261106/`（本地忽略目录）。主要文件为 `alpha-check-r2.log`、`android-cancel-red-host.log`、`android-cancel-green.log`、`connection-recovery.log`、`candidate-hashes.json`、`apk-install.log`、`product-connected-snapshot.json` 和 `product-audio-request-snapshot.json`。候选程序归档在 `target/android-windows-audio-20261106/`。
