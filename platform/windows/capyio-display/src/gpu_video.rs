//! Same-device RGB/YUV conversion and scaling. No desktop pixels are mapped on the CPU.
use std::{cell::RefCell, mem::ManuallyDrop};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG},
        Graphics::{
            Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile},
            Direct3D11::*,
            Dxgi::Common::*,
        },
    },
    core::{Interface, PCSTR, Result, s},
};

pub(super) fn compile(source: &[u8], entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>> {
    let mut code = None;
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            profile,
            0,
            0,
            &mut code,
            None,
        )?
    };
    let blob = code.ok_or(E_FAIL)?;
    Ok(unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
    .to_vec())
}
/// Typed render targets cover RGB input formats the video processor rejects.
struct RgbShader {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    chroma: Option<ID3D11PixelShader>,
    linear_pixel: ID3D11PixelShader,
    linear_chroma: Option<ID3D11PixelShader>,
    sampler: ID3D11SamplerState,
}
impl RgbShader {
    fn new(device: &ID3D11Device, nv12: bool) -> Result<Self> {
        let (mut vertex, mut sampler) = (None, None);
        let source = include_bytes!("ayuv.hlsl");
        unsafe {
            device.CreateVertexShader(
                &compile(source, s!("vertex"), s!("vs_5_0"))?,
                None,
                Some(&mut vertex),
            )?;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
        }
        let pixel = |entry| -> Result<ID3D11PixelShader> {
            let mut shader = None;
            unsafe {
                device.CreatePixelShader(
                    &compile(source, entry, s!("ps_5_0"))?,
                    None,
                    Some(&mut shader),
                )?;
            }
            shader.ok_or(E_FAIL.into())
        };
        Ok(Self {
            vertex: vertex.ok_or(E_FAIL)?,
            pixel: pixel(if nv12 { s!("luma") } else { s!("pixel") })?,
            chroma: nv12.then(|| pixel(s!("chroma"))).transpose()?,
            linear_pixel: pixel(if nv12 {
                s!("luma_linear")
            } else {
                s!("ayuv_linear")
            })?,
            linear_chroma: nv12.then(|| pixel(s!("chroma_linear"))).transpose()?,
            sampler: sampler.ok_or(E_FAIL)?,
        })
    }
    fn target(
        device: &ID3D11Device,
        texture: &ID3D11Texture2D,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11RenderTargetView> {
        let desc = D3D11_RENDER_TARGET_VIEW_DESC {
            Format: format,
            ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
            },
        };
        let mut view = None;
        unsafe { device.CreateRenderTargetView(texture, Some(&desc), Some(&mut view))? };
        view.ok_or(E_FAIL.into())
    }
    fn draw(
        &self,
        device: &ID3D11Device,
        input: &ID3D11Texture2D,
        output: &ID3D11Texture2D,
        size: (u32, u32),
        input_format: DXGI_FORMAT,
    ) -> Result<()> {
        let nv12 = self.chroma.is_some();
        let y = Self::target(
            device,
            output,
            if nv12 {
                DXGI_FORMAT_R8_UNORM
            } else {
                DXGI_FORMAT_R8G8B8A8_UNORM
            },
        )?;
        let uv = nv12
            .then(|| Self::target(device, output, DXGI_FORMAT_R8G8_UNORM))
            .transpose()?;
        let (chroma_width, chroma_height) = (size.0 / 2, size.1 / 2);
        let (primary, chroma) = if input_format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            (&self.linear_pixel, self.linear_chroma.as_ref())
        } else {
            (&self.pixel, self.chroma.as_ref())
        };
        let mut input_view = None;
        unsafe {
            device.CreateShaderResourceView(input, None, Some(&mut input_view))?;
            let context = device.GetImmediateContext()?;
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.PSSetShaderResources(0, Some(&[input_view]));
            let draw_plane = |target, shader: &ID3D11PixelShader, width, height| {
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: width as f32,
                    Height: height as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                context.OMSetRenderTargets(Some(&[Some(target)]), None);
                context.PSSetShader(shader, None);
                context.Draw(3, 0);
            };
            draw_plane(y, primary, size.0, size.1);
            if let Some((uv, shader)) = uv.zip(chroma) {
                draw_plane(uv, shader, chroma_width, chroma_height);
            }
            context.OMSetRenderTargets(None, None);
            context.PSSetShaderResources(0, Some(&[None]));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Nv12Conversion {
    intermediate: Option<(DXGI_FORMAT, u32, u32, ID3D11Texture2D)>,
    shader: Option<RgbShader>,
    shader_formats: Vec<DXGI_FORMAT>,
}

pub(super) struct VideoProcessor {
    device: ID3D11Device,
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    size: (u32, u32),
    ayuv: RefCell<Option<RgbShader>>,
    nv12: RefCell<Nv12Conversion>,
}
impl VideoProcessor {
    pub(super) fn new(
        device: &ID3D11Device,
        input: (u32, u32),
        output: (u32, u32),
        refresh: u32,
        encode: bool,
    ) -> Result<Self> {
        let video: ID3D11VideoDevice = device.cast()?;
        let context: ID3D11VideoContext1 = unsafe { device.GetImmediateContext()? }.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: refresh,
            Denominator: 1000,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = unsafe { video.CreateVideoProcessorEnumerator(&desc)? };
        let processor = unsafe { video.CreateVideoProcessor(&enumerator, 0)? };
        let rgb = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        let yuv = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
        let (source, destination) = if encode { (rgb, yuv) } else { (yuv, rgb) };
        unsafe {
            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            context.VideoProcessorSetStreamColorSpace1(&processor, 0, source);
            context.VideoProcessorSetOutputColorSpace1(&processor, destination);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
        }
        Ok(Self {
            device: device.clone(),
            video,
            context,
            enumerator,
            processor,
            size: output,
            ayuv: RefCell::new(None),
            nv12: RefCell::new(Nv12Conversion::default()),
        })
    }
    pub(super) fn require_conversion(
        &self,
        input: DXGI_FORMAT,
        output: DXGI_FORMAT,
        encode: bool,
    ) -> Result<()> {
        let rgb = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        let yuv = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
        let (source, dest) = if encode { (rgb, yuv) } else { (yuv, rgb) };
        let caps: ID3D11VideoProcessorEnumerator1 = self.enumerator.cast()?;
        if unsafe { caps.CheckVideoProcessorFormatConversion(input, source, output, dest)? }
            .as_bool()
        {
            Ok(())
        } else {
            Err(windows::core::Error::new(
                E_FAIL,
                "GPU video processor lacks selected format conversion",
            ))
        }
    }
    pub(super) fn prepare_encoding(&mut self, format: DXGI_FORMAT) -> Result<()> {
        let support = self.require_conversion(DXGI_FORMAT_B8G8R8A8_UNORM, format, true);
        if format == DXGI_FORMAT_NV12 {
            if support.is_err() {
                self.nv12.get_mut().shader = Some(RgbShader::new(&self.device, true)?);
            }
            return Ok(());
        }
        if support.is_ok() || format != DXGI_FORMAT_AYUV {
            return support;
        }
        let sample = self.texture(format)?;
        RgbShader::target(&self.device, &sample, DXGI_FORMAT_R8G8B8A8_UNORM)?;
        *self.ayuv.get_mut() = Some(RgbShader::new(&self.device, false)?);
        Ok(())
    }
    /// Each submitted sample owns a texture until the asynchronous MFT releases it.
    pub(super) fn convert(
        &self,
        input: &ID3D11Texture2D,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Texture2D> {
        let output = self.texture(format)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { input.GetDesc(&mut desc) };
        if format == DXGI_FORMAT_NV12 {
            self.convert_nv12(input, desc, &output)?;
        } else {
            let mut ayuv = self.ayuv.borrow_mut();
            if ayuv.is_none() {
                if !hdr_input(desc.Format)
                    && self
                        .blit_rgb(
                            input,
                            desc,
                            &output,
                            &mut self.nv12.borrow_mut().intermediate,
                        )
                        .is_ok()
                {
                    return Ok(output);
                }
                *ayuv = Some(RgbShader::new(&self.device, false)?);
            }
            ayuv.as_ref().ok_or(E_FAIL)?.draw(
                &self.device,
                input,
                &output,
                self.size,
                desc.Format,
            )?;
        }
        Ok(output)
    }
    fn convert_nv12(
        &self,
        input: &ID3D11Texture2D,
        desc: D3D11_TEXTURE2D_DESC,
        output: &ID3D11Texture2D,
    ) -> Result<()> {
        let mut nv12 = self.nv12.borrow_mut();

        let mut processor_error = None;
        if !hdr_input(desc.Format) && !nv12.shader_formats.contains(&desc.Format) {
            match self.blit_rgb(input, desc, output, &mut nv12.intermediate) {
                Ok(()) => return Ok(()),
                Err(e) => processor_error = Some(e),
            }
        }
        if nv12.shader.is_none() {
            nv12.shader = Some(RgbShader::new(&self.device, true)?);
        }
        let result = nv12.shader.as_ref().ok_or(E_FAIL)?.draw(
            &self.device,
            input,
            output,
            self.size,
            desc.Format,
        );
        if let Some(error) = processor_error {
            result.map_err(|shader| {
                windows::core::Error::new(
                    shader.code(),
                    format!("video processor: {error}; NV12 shader: {shader}"),
                )
            })?;
            nv12.shader_formats.push(desc.Format);
        } else {
            result?;
        }
        Ok(())
    }

    fn blit_rgb(
        &self,
        input: &ID3D11Texture2D,
        desc: D3D11_TEXTURE2D_DESC,
        output: &ID3D11Texture2D,
        intermediate: &mut Option<(DXGI_FORMAT, u32, u32, ID3D11Texture2D)>,
    ) -> Result<()> {
        let compatible = D3D11_BIND_DECODER
            | D3D11_BIND_VIDEO_ENCODER
            | D3D11_BIND_RENDER_TARGET
            | D3D11_BIND_UNORDERED_ACCESS;
        if desc.BindFlags == 0 || desc.BindFlags & compatible.0 as u32 != 0 {
            return self.blit(input, 0, output);
        }
        if desc.SampleDesc.Count != 1 || desc.MipLevels != 1 || desc.ArraySize != 1 {
            return Err(E_INVALIDARG.into());
        }
        if intermediate
            .as_ref()
            .is_none_or(|(f, w, h, _)| (*f, *w, *h) != (desc.Format, desc.Width, desc.Height))
        {
            let mut copy = None;
            let compatible = D3D11_TEXTURE2D_DESC {
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                Usage: D3D11_USAGE_DEFAULT,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            unsafe {
                self.device
                    .CreateTexture2D(&compatible, None, Some(&mut copy))?;
            }
            *intermediate = Some((desc.Format, desc.Width, desc.Height, copy.ok_or(E_FAIL)?));
        }
        let (_, _, _, copy) = intermediate.as_ref().ok_or(E_FAIL)?;
        unsafe {
            self.device.GetImmediateContext()?.CopyResource(copy, input);
        }
        self.blit(copy, 0, output)
    }

    fn texture(&self, format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
        if format == DXGI_FORMAT_NV12
            && (!self.size.0.is_multiple_of(2) || !self.size.1.is_multiple_of(2))
        {
            return Err(windows::core::Error::new(
                E_INVALIDARG,
                "NV12 output dimensions must be even",
            ));
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: self.size.0,
            Height: self.size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let mut output = None;
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut output))?
        };
        output.ok_or(E_FAIL.into())
    }
    pub(super) fn blit(
        &self,
        input: &ID3D11Texture2D,
        slice: u32,
        output: &ID3D11Texture2D,
    ) -> Result<()> {
        let iv = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: slice,
                },
            },
            ..Default::default()
        };
        let ov = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let mut input_view = None;
        let mut output_view = None;
        unsafe {
            self.video
                .CreateVideoProcessorInputView(input, &self.enumerator, &iv, Some(&mut input_view))
                .map_err(|e| {
                    windows::core::Error::new(e.code(), format!("VideoProcessor input view: {e}"))
                })?;
            self.video
                .CreateVideoProcessorOutputView(
                    output,
                    &self.enumerator,
                    &ov,
                    Some(&mut output_view),
                )
                .map_err(|e| {
                    windows::core::Error::new(e.code(), format!("VideoProcessor output view: {e}"))
                })?;
        }
        let output_view = output_view.ok_or(E_FAIL)?;
        let input_view = input_view.ok_or(E_FAIL)?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(input_view)),
            ..Default::default()
        };
        let result = unsafe {
            self.context.VideoProcessorBlt(
                &self.processor,
                &output_view,
                0,
                std::slice::from_ref(&stream),
            )
        };
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        result.map_err(|e| windows::core::Error::new(e.code(), format!("VideoProcessor blit: {e}")))
    }
}

fn hdr_input(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R10G10B10A2_UNORM
    )
}
