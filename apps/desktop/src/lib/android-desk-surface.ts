export type AndroidDeskSurface = 'touchpad' | 'gamepad' | 'display' | 'camera';

export const surfaceTitle: Record<AndroidDeskSurface, string> = {
  touchpad: '全屏触控板',
  gamepad: '全屏手柄与体感',
  display: '全屏显示接收',
  camera: '用作电脑摄像头',
};
