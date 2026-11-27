//! Local GPU composition over the last decoded desktop, including bitwise AND/XOR cursors.
use capyio_display_transport::cursor::{CursorPosition, CursorShape, ShapeId};
use windows::{
    Win32::{
        Foundation::E_FAIL,
        Graphics::{Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Direct3D11::*, Dxgi::Common::*},
    },
    core::{Result, s},
};

use crate::gpu_video::compile;
const SHADER: &[u8] = include_bytes!("cursor_layer.hlsl");
struct Shape {
    id: ShapeId,
    view: ID3D11ShaderResourceView,
    size: [u32; 2],
    hot: [u32; 2],
    kind: u32,
}
#[repr(C)]
#[derive(Default)]
struct Params {
    origin: [f32; 2],
    inverse_scale: [f32; 2],
    size: [u32; 2],
    kind: u32,
    visible: u32,
}
pub(super) struct Layer {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    params: ID3D11Buffer,
    pub(super) desktop: ID3D11Texture2D,
    bg: ID3D11ShaderResourceView,
    view: [u32; 2],
    scale: [f32; 2],
    shape: Option<Shape>,
    pos: Option<CursorPosition>,
}
impl Layer {
    pub(super) fn new(device: &ID3D11Device, video: [u32; 2], view: [u32; 2]) -> Result<Self> {
        let (mut vs, mut ps, mut params, mut desktop, mut bg) = (None, None, None, None, None);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: view[0],
            Height: view[1],
            ArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
            ..Default::default()
        };
        unsafe {
            device.CreateVertexShader(
                &compile(SHADER, s!("vertex"), s!("vs_5_0"))?,
                None,
                Some(&mut vs),
            )?;
            device.CreatePixelShader(
                &compile(SHADER, s!("pixel"), s!("ps_5_0"))?,
                None,
                Some(&mut ps),
            )?;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Params>() as u32,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut params),
            )?;
            device.CreateTexture2D(&desc, None, Some(&mut desktop))?;
        }
        let desktop = desktop.ok_or(E_FAIL)?;
        unsafe { device.CreateShaderResourceView(&desktop, None, Some(&mut bg))? };
        Ok(Self {
            device: device.clone(),
            ctx: unsafe { device.GetImmediateContext()? },
            vs: vs.ok_or(E_FAIL)?,
            ps: ps.ok_or(E_FAIL)?,
            params: params.ok_or(E_FAIL)?,
            desktop,
            bg: bg.ok_or(E_FAIL)?,
            view,
            scale: [
                view[0] as f32 / video[0] as f32,
                view[1] as f32 / video[1] as f32,
            ],
            shape: None,
            pos: None,
        })
    }
    pub(super) fn update(&mut self, pos: CursorPosition, s: Option<&CursorShape>) -> Result<bool> {
        if self.pos == Some(pos) {
            return Ok(false);
        }
        if let Some(s) = s
            && self.shape.as_ref().is_none_or(|sh| sh.id != s.id())
        {
            let b = s.encoded();
            let word = |i| u32::from(u16::from_be_bytes([b[i], b[i + 1]]));
            let size = [word(1), word(3)];
            let w = size[0] as usize;
            let h = size[1] as usize;
            let src = &b[9..];
            let mut rgba = Vec::with_capacity(w * h * 4);
            if b[0] == 1 {
                let pitch = w.div_ceil(8);
                for y in 0..h {
                    for x in 0..w {
                        let i = y * pitch + x / 8;
                        let mask = 128 >> (x % 8);
                        rgba.extend([
                            if src[i] & mask != 0 { 255 } else { 0 },
                            if src[h * pitch + i] & mask != 0 {
                                255
                            } else {
                                0
                            },
                            0u8,
                            0,
                        ]);
                    }
                }
            } else {
                for p in src.chunks_exact(4) {
                    rgba.extend([p[2], p[1], p[0], p[3]]);
                }
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size[0],
                Height: size[1],
                ArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UINT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: rgba.as_ptr().cast(),
                SysMemPitch: size[0] * 4,
                ..Default::default()
            };
            let (mut tex, mut view) = (None, None);
            unsafe {
                self.device
                    .CreateTexture2D(&desc, Some(&data), Some(&mut tex))?;
                self.device
                    .CreateShaderResourceView(&tex.ok_or(E_FAIL)?, None, Some(&mut view))?;
            }
            self.shape = Some(Shape {
                id: s.id(),
                view: view.ok_or(E_FAIL)?,
                size,
                hot: [word(5), word(7)],
                kind: b[0] as u32,
            });
        }
        self.pos = Some(pos);
        Ok(true)
    }
    pub(super) fn draw(&self, target: &ID3D11Texture2D) -> Result<()> {
        let mut params = Params::default();
        if let (Some(s), Some(p)) = (&self.shape, self.pos)
            && p.visible
            && p.shape == s.id
        {
            params = Params {
                origin: [
                    f32::from(p.x_norm) * (self.view[0] - 1) as f32 / 65535.
                        - s.hot[0] as f32 * self.scale[0],
                    f32::from(p.y_norm) * (self.view[1] - 1) as f32 / 65535.
                        - s.hot[1] as f32 * self.scale[1],
                ],
                inverse_scale: [1. / self.scale[0], 1. / self.scale[1]],
                size: s.size,
                kind: s.kind,
                visible: 1,
            };
        }
        let mut rt = None;
        unsafe {
            self.device
                .CreateRenderTargetView(target, None, Some(&mut rt))?;
            self.ctx.UpdateSubresource(
                &self.params,
                0,
                None,
                (&params as *const Params).cast(),
                0,
                0,
            );
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.view[0] as f32,
                Height: self.view[1] as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            self.ctx.OMSetRenderTargets(Some(&[rt]), None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx
                .PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
            self.ctx.PSSetShaderResources(
                0,
                Some(&[
                    Some(self.bg.clone()),
                    self.shape.as_ref().map(|s| s.view.clone()),
                ]),
            );
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None, None]));
            self.ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hardware_overlay_shaders_compile_without_opening_a_display() {
        compile(SHADER, s!("vertex"), s!("vs_5_0")).unwrap();
        compile(SHADER, s!("pixel"), s!("ps_5_0")).unwrap();
    }
}
