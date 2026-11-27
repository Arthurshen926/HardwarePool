//! Confined to the AudioTrack writer thread. No native handles cross JNI.
use super::*;
use capyio_audio::mixer::{
    AudioBearer, InputResult, MIXER_INPUTS, MixControls, PacketInput, SinkMixer,
};
use std::sync::Arc;

#[derive(Default)]
struct Hub {
    mixer: SinkMixer,
    inputs: [Option<(PacketInput, Arc<MixControls>)>; MIXER_INPUTS],
}
thread_local! {static HUB: RefCell<Hub> = RefCell::new(Hub::default());}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_SpeakerMixer_attach(
    _: EnvUnowned,
    _: JClass,
    overlay: jboolean,
) -> jint {
    HUB.with_borrow_mut(|hub| {
        let Some((slot, input, control)) = hub.mixer.attach(if overlay {
            AudioBearer::Tailscale
        } else {
            AudioBearer::Lan
        }) else {
            return -1;
        };
        hub.inputs[slot] = Some((input, control));
        slot as jint
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_SpeakerMixer_detach(
    _: EnvUnowned,
    _: JClass,
    slot: jint,
) {
    HUB.with_borrow_mut(|hub| {
        if let Some(input) = hub.inputs.get_mut(slot as usize) {
            *input = None;
            hub.mixer.detach(slot as usize);
        }
    });
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_SpeakerMixer_push(
    mut env: EnvUnowned,
    _: JClass,
    slot: jint,
    first: jlong,
    arrival: jlong,
    data: JByteArray,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<_> {
        let len = data.len(env)?;
        if first < 0 || arrival < 0 || len == 0 || len > 3840 || len % 4 != 0 {
            return Ok(false);
        }
        let mut bytes = [0i8; 3840];
        data.get_region(env, 0, &mut bytes[..len])?;
        let mut frames = [[0.0; 2]; 960];
        for (pair, pcm) in frames.iter_mut().zip(bytes[..len].chunks_exact(4)) {
            for ch in 0..2 {
                pair[ch] = f32::from(i16::from_le_bytes([
                    pcm[ch * 2] as u8,
                    pcm[ch * 2 + 1] as u8,
                ])) / 32768.0;
            }
        }
        Ok(HUB.with_borrow_mut(|hub| {
            hub.inputs
                .get_mut(slot as usize)
                .and_then(Option::as_mut)
                .is_some_and(|(input, _)| {
                    input.push(first as u64, &frames[..len / 4], arrival as u64)
                        == InputResult::Accepted
                })
        }))
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_SpeakerMixer_levels(
    _: EnvUnowned,
    _: JClass,
    slot: jint,
    gain: f32,
    mute: jboolean,
    bearer: jint,
) -> jlong {
    HUB.with_borrow_mut(|hub| {
        let Some(Some((input, controls))) = hub.inputs.get_mut(slot as usize) else {
            return 0;
        };
        input.set_bearer(match bearer {
            0 => AudioBearer::Usb,
            2 => AudioBearer::Wireless,
            3 => AudioBearer::Tailscale,
            _ => AudioBearer::Lan,
        });
        controls.set_gain(gain);
        controls.set_muted(mute);
        let (peak, rms) = controls.levels();
        ((u64::from(peak.to_bits()) << 32) | u64::from(rms.to_bits())) as jlong
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_SpeakerMixer_render(
    mut env: EnvUnowned,
    _: JClass,
    out: JFloatArray,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let mut block = [[0f32; 2]; 240];
        HUB.with_borrow_mut(|hub| hub.mixer.render(&mut block));
        out.set_region(env, 0, block.as_flattened())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_SpeakerMixer_played(
    _: EnvUnowned,
    _: JClass,
    slot: jint,
) -> jlong {
    HUB.with_borrow(|hub| {
        hub.inputs
            .get(slot as usize)
            .and_then(Option::as_ref)
            .map_or(0, |(_, c)| c.played_frames() as jlong)
    })
}
