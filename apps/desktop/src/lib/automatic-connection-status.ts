/** Presentation only: never grants trust or changes the connection preference. */
export function automaticConnectionStatus(state: {
  enabled: boolean;
  listening: boolean;
  connected: boolean;
  paired: boolean;
  hasEndpoint: boolean;
  hasInterface: boolean;
}): string {
  if (!state.enabled) return "自动连接已关闭；重启后需要手动连接。现有连接不会因此断开。";
  if (state.connected) return "已建立认证连接；自动连接保持启用，硬件仍需单独申请使用。";
  if (!state.paired) return "尚无有效配对设备；自动发现不会自动信任陌生节点。";
  if (state.listening && state.hasEndpoint) return "后台节点可接受入站连接，也会主动连接已配对设备。";
  if (state.hasEndpoint) return "将尝试上次认证成功的地址；不依赖组播发现，仍校验配对证书。";
  if (state.hasInterface) return "等待发现已配对设备；若网络不支持发现，请手动成功连接一次以保存地址。";
  return "目前没有可用于自动连接的地址。后台会继续发现设备，也可以手动填写地址。";
}
