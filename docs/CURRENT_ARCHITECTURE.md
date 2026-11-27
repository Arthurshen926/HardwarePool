# CapyIO 当前架构导航

2026-11-24 · Windows 和 Android 的 v2 M0 实现。决策依据见 [ADR 1600](adr/1600-v2-personal-mesh-baseline-and-legacy-purge.md)。

| 边界 | 所有者与职责 |
| --- | --- |
| Core / Runtime | 保存 Node、Port、Route、Session、授权、租约和有序事件。 |
| Windows Node Host | `--node-host` 打开用户与会话范围的本地 IPC，加载持久身份，注册本机目录。新安装的远端节点、Session 和 Route 均为零。 |
| Windows UI | 通过 `host_commands.rs` 的有界命令访问 Host。关闭窗口后，Host 继续拥有连接及工作线程。 |
| Control Host / Link / TLS | 配对后校验 Session 的对端身份，再交换目录和路由控制。UI 用节点 ID 和能力 ID 寻址，路由两端各自携带 Port 标识。 |
| Windows Broker | 管理独立受 SID 限制的原生音频控制端点和相机共享内存分配。旧音频 UDP 限显式实验环境。 |
| Windows 平台能力 | 本机触控板/VHF、DSU 和原生媒体有独立边界。相机接收目录标记离线，启动返回 `CAPY.CAMERA.SECURE_TRANSPORT_UNAVAILABLE`。 |
| Android | 唯一应用 `dev.capyio.android`。AudioNodeService 持有前台与硬件生命周期，AndroidCatalogModule 恢复共享选择，Rust JNI 投影目录。 |
| 显示 | 两端均省略可路由的显示端口。启动返回 `CAPY.DISPLAY.ENGINE_UNAVAILABLE`，停止可重复。Windows 保留拓扑、IDD 和 SudoVDA 控制边界。 |
| Shared Vue | schema 6 展示本机能力、对端资源、真实路由与就绪状态。Windows 快照包含 Runtime 事件序号和有界观测内容的等值标记。浏览器预览以空目录启动，CLI fixture 需显式指定子命令。 |

协议、授权与验证分别见 [Protocol](PROTOCOL.md)、[Security Model](SECURITY_MODEL.md) 和 [Testing](TESTING.md)。
