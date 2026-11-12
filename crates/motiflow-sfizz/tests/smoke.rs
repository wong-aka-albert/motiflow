use std::path::PathBuf;

use motiflow_sfizz::SfizzLibrary;

#[test]
fn renders_a_note_offline() {
    let library = match SfizzLibrary::load_default() {
        Ok(library) => library,
        Err(error) => {
            eprintln!("跳过 sfizz smoke test：{error}");
            return;
        }
    };

    let sfz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sine.sfz");
    let mut synth = library.create(&sfz, 48_000.0, 1024).expect("加载测试 SFZ");
    assert_eq!(synth.num_regions(), 1, "SFZ region 没加载");

    synth.note_on(0, 60, 100);
    let mut left = vec![0.0f32; 1024];
    let mut right = vec![0.0f32; 1024];
    let mut peak = 0.0f32;
    for block in 0..8 {
        if block == 2 {
            synth.note_off(0, 60, 0);
        }
        synth.render(&mut left, &mut right).expect("渲染失败");
        for &sample in left.iter().chain(right.iter()) {
            peak = peak.max(sample.abs());
        }
    }
    assert!(peak > 0.01, "没有渲染出声音，peak={peak}");
}
