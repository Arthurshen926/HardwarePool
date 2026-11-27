use capyio_audio::mixer::{AudioBearer, InputResult, SinkMixer};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;
thread_local! {static COUNT:Cell<Option<usize>>=const{Cell::new(None)};}
#[global_allocator]
static ALLOC: Counting = Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        COUNT.with(|c| c.set(c.get().map(|n| n + 1)));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) }
    }
}
#[test]
fn three_independent_inputs_render_without_allocating() {
    let mut mixer = SinkMixer::default();
    let mut lanes: Vec<_> = (0..3)
        .map(|_| mixer.attach(AudioBearer::Usb).unwrap())
        .collect();
    for (_, input, _) in &mut lanes {
        assert_eq!(input.push(0, &[[0.5, -0.5]; 960], 0), InputResult::Accepted);
        assert_eq!(input.push(0, &[[0.0; 2]; 2], 1), InputResult::Duplicate);
    }
    lanes[0].2.set_gain(0.5);
    lanes[1].2.set_muted(true);
    assert!(!lanes[2].2.set_gain(f32::NAN));
    let mut out = [[0.0; 2]; 480];
    COUNT.with(|c| c.set(Some(0)));
    mixer.render(&mut out);
    assert_eq!(COUNT.with(|c| c.take()), Some(0));
    assert!(out[0][0] > 0.8 && out[0][0] < 1.0);
    for pair in out {
        assert_eq!(pair[0], -pair[1]);
    }
    assert!((out[479][0] - 0.75).abs() < 0.0001);
    assert!(out.windows(2).all(|p| (p[0][0] - p[1][0]).abs() < 0.005));
    assert!(lanes[0].2.levels().0 > 0.25);
    assert!(lanes[2].2.levels().1 > 0.49);
    mixer.render(&mut out);
    assert_eq!(lanes[1].2.levels(), (0.0, 0.0));
    assert_eq!(lanes[2].1.push(0, &[[0.0; 2]], 50), InputResult::Late);
    mixer.detach(lanes[1].0);
    let (_, _, new_control) = mixer.attach(AudioBearer::Usb).unwrap();
    assert!(!new_control.muted());
}
