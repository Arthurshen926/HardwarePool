import type { AudioUseDirection, UiAudioSelfCheck } from './types';

export function audioCheckSummary(direction: AudioUseDirection, check?: UiAudioSelfCheck | null): string {
  if (!check) return '尚未执行自检。';
  if (check.action <= 3) return direction === 'speaker' ? '正在播放三次短测试音，约 3 秒自动结束。' : '正在检查，约 5 秒；请对 Android 麦克风说话。';
  if (check.action === 6) return '自检已取消；原音频通路的启停状态请看上方。';
  if (check.action === 5) return check.detail || '自检未完成，请检查两端连接和组件后重试。';
  if (direction === 'speaker') return '测试音发送已结束；是否从 Android 扬声器听到三次短音，需要你确认。';
  if (!check.captureSeen || !check.windowsReceived || !check.consumerReceived) return '端到端交付尚未验证完整；请按下方未通过阶段检查。';
  if (!check.signalDetected) return 'Windows 已收到样本，但本次未检测到明显声音。请检查麦克风静音、距离和音量，再说话重试。';
  return 'CapyIO 到 Windows 虚拟输入的声音自检通过；会议或录音应用仍需选择该输入并自行确认。';
}

export function currentAudioCheck(routeId: string | undefined, requestId: string, check?: UiAudioSelfCheck | null): UiAudioSelfCheck | undefined {
  return check && check.routeId === routeId && (!requestId || check.requestId === requestId) ? check : undefined;
}
