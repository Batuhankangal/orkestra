//! Elle koşulan yoklamalar (ölçüm kaydı kanit/medya-vision.md). ONNX Runtime kitaplığı süreç başına bir kez
//! yüklenir: denenecek kopya `PROBE_DLL` ortam değişkeniyle verilir. Ürün sınamaları bu dosyayı kullanmaz.
//! Koşma: `PROBE_DLL=<dll> cargo test -p orkestra-media --test vision_ortprobe -- --ignored --nocapture`.
use ort::session::Session;
use ort::value::Tensor;

fn env() -> ort::environment::Environment {
    let dll = std::env::var("PROBE_DLL").expect("PROBE_DLL");
    println!("ort MINOR_VERSION={} dll={dll}", ort::MINOR_VERSION);
    ort::init_from(&dll).unwrap_or_else(|e| panic!("init_from {dll}: {e}")).build().expect("env build")
}

fn media() -> std::path::PathBuf {
    std::env::temp_dir().join("orkestra-test-media")
}

#[test]
#[ignore = "elle koşulan yoklama: kitaplık sürümü ve model biçimleri"]
fn probe_models() {
    let env = env();
    let t = media();
    for m in ["ocr/PP-OCRv5_mobile_det_infer.onnx", "ocr/latin_PP-OCRv5_mobile_rec_infer.onnx", "lama/lama.onnx"] {
        match Session::builder(&env).unwrap().commit_from_file(t.join(m)) {
            Ok(s) => {
                for i in s.inputs() {
                    println!("{m} IN {} {:?}", i.name(), i.dtype());
                }
                for o in s.outputs() {
                    println!("{m} OUT {} {:?}", o.name(), o.dtype());
                }
            }
            Err(e) => println!("{m} LOAD FAIL {e}"),
        }
    }
    let mut det = Session::builder(&env).unwrap().commit_from_file(t.join("ocr/PP-OCRv5_mobile_det_infer.onnx")).unwrap();
    let x = Tensor::from_array((vec![1usize, 3, 64, 64], vec![0.5f32; 3 * 64 * 64])).unwrap();
    let out = det.run(ort::inputs![x]).unwrap();
    let (shape, data) = out[0].try_extract_tensor::<f32>().unwrap();
    println!("det run ok shape={shape:?} n={}", data.len());
}

/// LaMa ölçeği ve maske yönü: düz gri (128) zemin üstünde siyah kare; kare maskelenir. Dört düzen denenir
/// (girdi 0..1 ya da 0..255; maske 1=sil ya da 0=sil); her birinde kare içi ortalama ve kare dışı ortalama yazılır.
#[test]
#[ignore = "elle koşulan yoklama: LaMa ölçeği ve maske yönü"]
fn probe_lama_scale_and_mask() {
    let env = env();
    let mut s = Session::builder(&env).unwrap().commit_from_file(media().join("lama/lama.onnx")).unwrap();
    let n = 512 * 512;
    let inside = |i: usize| {
        let (x, y) = (i % 512, i / 512);
        (200..300).contains(&x) && (200..300).contains(&y)
    };
    for (scale, hole) in [(1.0f32 / 255.0, 1.0f32), (1.0, 1.0), (1.0 / 255.0, 0.0)] {
        let mut img = vec![0f32; 3 * n];
        let mut mask = vec![0f32; n];
        for i in 0..n {
            let v = if inside(i) { 0.0 } else { 128.0 };
            for c in 0..3 {
                img[c * n + i] = v * scale;
            }
            mask[i] = if inside(i) { hole } else { 1.0 - hole };
        }
        let ti = Tensor::from_array((vec![1usize, 3, 512, 512], img)).unwrap();
        let tm = Tensor::from_array((vec![1usize, 1, 512, 512], mask)).unwrap();
        let t0 = std::time::Instant::now();
        let out = s.run(ort::inputs!["l_image_" => ti, "l_mask_" => tm]).unwrap();
        let (_, d) = out[0].try_extract_tensor::<f32>().unwrap();
        let (mut si, mut ni, mut so, mut no, mut mx) = (0f64, 0f64, 0f64, 0f64, f32::MIN);
        for i in 0..n {
            mx = mx.max(d[i]);
            if inside(i) {
                si += d[i] as f64;
                ni += 1.0;
            } else {
                so += d[i] as f64;
                no += 1.0;
            }
        }
        println!("scale={scale} hole={hole}: inside_mean={:.2} outside_mean={:.2} max={mx:.2} ms={}", si / ni, so / no, t0.elapsed().as_millis());
    }
}
