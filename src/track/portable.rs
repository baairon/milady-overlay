//! macOS and Linux: nokhwa for the camera (AVFoundation, Video4Linux), tract
//! for the models.

use super::{Frame, SIZE};
use nokhwa::utils::{ApiBackend, CameraFormat, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};
use tract_onnx::{
    pb::{AttributeProto, ModelProto, NodeProto, TensorProto, tensor_proto::DataType},
    prelude::*,
};
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

/// Asks for camera access where the system wants that first, and spreads
/// the models over a few cores.
pub fn init() {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    if threads > 1 {
        tract_linalg::multithread::set_default_executor(tract_linalg::multithread::Executor::multithread(threads));
    }
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = std::sync::mpsc::channel();
        nokhwa::nokhwa_initialize(move |_| {
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(std::time::Duration::from_secs(60));
    }
}

/// Camera names in the order the tracker indexes them.
pub fn cameras() -> Vec<String> {
    nokhwa::query(ApiBackend::Auto).map(|list| list.iter().map(|c| c.human_name()).collect()).unwrap_or_default()
}

pub struct Camera {
    cam: nokhwa::Camera,
    pub w: usize,
    pub h: usize,
}

impl Camera {
    /// Opens a camera near 640x480 at 30 fps.
    pub fn open(index: usize) -> Result<Self, String> {
        let list = nokhwa::query(ApiBackend::Auto).map_err(|e| e.to_string())?;
        let info = list.get(index).ok_or("no such camera")?;
        let want = CameraFormat::new(Resolution::new(640, 480), FrameFormat::MJPEG, 30);
        let format = RequestedFormat::new::<nokhwa::pixel_format::RgbFormat>(RequestedFormatType::Closest(want));
        let mut cam = nokhwa::Camera::new(info.index().clone(), format).map_err(|e| e.to_string())?;
        cam.open_stream().map_err(|e| e.to_string())?;
        let r = cam.resolution();
        Ok(Camera { cam, w: r.width() as usize, h: r.height() as usize })
    }

    /// Waits for the next frame and stores it as BGRX.
    pub fn read(&mut self, f: &mut Frame) -> Result<bool, String> {
        let buf = self.cam.frame().map_err(|e| e.to_string())?;
        let r = buf.resolution();
        let (w, h) = (r.width() as usize, r.height() as usize);
        if !to_bgrx(buf.source_frame_format(), buf.buffer(), w, h, f) {
            return Ok(false);
        }
        (self.w, self.h) = (f.w, f.h);
        Ok(true)
    }
}

/// BT.601 limited-range YUV to BGRX.
fn yuv(y: u8, u: u8, v: u8) -> [u8; 4] {
    let (c, d, e) = (1.164 * (y as f32 - 16.0), u as f32 - 128.0, v as f32 - 128.0);
    let clamp = |x: f32| x.round().clamp(0.0, 255.0) as u8;
    [clamp(c + 2.017 * d), clamp(c - 0.392 * d - 0.813 * e), clamp(c + 1.596 * e), 255]
}

/// Converts a camera frame of any format nokhwa reports into BGRX.
fn to_bgrx(format: FrameFormat, data: &[u8], w: usize, h: usize, f: &mut Frame) -> bool {
    let n = w * h;
    f.px.clear();
    f.px.reserve(n * 4);
    match format {
        FrameFormat::MJPEG => {
            let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
            let mut dec = JpegDecoder::new_with_options(ZCursor::new(data), options);
            let Ok(px) = dec.decode() else { return false };
            let Some((dw, dh)) = dec.dimensions() else { return false };
            (f.w, f.h, f.px) = (dw, dh, px);
            return f.px.len() == dw * dh * 4;
        }
        FrameFormat::YUYV if data.len() >= n * 2 => {
            for q in data[..n * 2].as_chunks::<4>().0 {
                f.px.extend(yuv(q[0], q[1], q[3]));
                f.px.extend(yuv(q[2], q[1], q[3]));
            }
        }
        FrameFormat::NV12 if data.len() >= n * 3 / 2 => {
            let (luma, chroma) = data.split_at(n);
            for y in 0..h {
                for x in 0..w {
                    let c = (y / 2) * w + (x & !1);
                    f.px.extend(yuv(luma[y * w + x], chroma[c], chroma[c + 1]));
                }
            }
        }
        FrameFormat::GRAY if data.len() >= n => {
            for &g in &data[..n] {
                f.px.extend([g, g, g, 255]);
            }
        }
        FrameFormat::RAWRGB if data.len() >= n * 3 => {
            for p in data[..n * 3].as_chunks::<3>().0 {
                f.px.extend([p[2], p[1], p[0], 255]);
            }
        }
        FrameFormat::RAWBGR if data.len() >= n * 3 => {
            for p in data[..n * 3].as_chunks::<3>().0 {
                f.px.extend([p[0], p[1], p[2], 255]);
            }
        }
        _ => return false,
    }
    (f.w, f.h) = (w, h);
    true
}

pub struct Net {
    plan: Arc<TypedRunnableModel>,
}

/// OpenSeeFace's models were optimized by ONNX Runtime into its own
/// `FusedConv` op; tract reads them once each is split back into a standard
/// convolution and its activation.
fn unfuse(proto: &mut ModelProto) {
    let Some(graph) = proto.graph.as_mut() else { return };
    let mut nodes = Vec::with_capacity(graph.node.len());
    for mut n in std::mem::take(&mut graph.node) {
        if n.op_type != "FusedConv" {
            nodes.push(n);
            continue;
        }
        let attr = |n: &NodeProto, k: &str| n.attribute.iter().find(|a| a.name == k).cloned();
        let act = attr(&n, "activation").map(|a: AttributeProto| String::from_utf8_lossy(&a.s).into_owned());
        let params = attr(&n, "activation_params").map(|a| a.floats).unwrap_or_default();
        n.attribute.retain(|a| a.name != "activation" && a.name != "activation_params");
        n.op_type = "Conv".into();
        n.domain = String::new();
        let Some(act) = act else {
            nodes.push(n);
            continue;
        };
        let out = std::mem::take(&mut n.output);
        let mid = format!("{}_conv", n.name);
        n.output = vec![mid.clone()];
        let mut a = NodeProto {
            name: format!("{}_act", n.name),
            op_type: act.clone(),
            input: vec![mid],
            output: out,
            ..Default::default()
        };
        if act == "Clip" {
            for (v, bound) in params.iter().zip(["min", "max"]) {
                let name = format!("{}_{bound}", n.name);
                graph.initializer.push(TensorProto {
                    name: name.clone(),
                    data_type: DataType::Float as i32,
                    float_data: vec![*v],
                    ..Default::default()
                });
                a.input.push(name);
            }
        } else if act == "LeakyRelu"
            && let Some(alpha) = params.first()
        {
            a.attribute.push(AttributeProto { name: "alpha".into(), f: *alpha, r#type: 1, ..Default::default() });
        }
        nodes.push(n);
        nodes.push(a);
    }
    graph.node = nodes;
}

impl Net {
    pub fn new(_name: &str, model: &[u8]) -> Result<Self, String> {
        let load = || -> TractResult<Arc<TypedRunnableModel>> {
            let onnx = tract_onnx::onnx();
            let mut proto = onnx.proto_model_for_read(&mut &*model)?;
            unfuse(&mut proto);
            let plan = onnx
                .model_for_proto_model(&proto)?
                .with_input_fact(0, f32::fact([1, 3, SIZE, SIZE]).into())?
                .into_optimized()?
                .into_runnable()?;
            Ok(plan)
        };
        Ok(Net { plan: load().map_err(|e| e.to_string())? })
    }

    pub fn run(&self, data: &[f32]) -> Result<Vec<Vec<f32>>, String> {
        let input = Tensor::from_shape(&[1, 3, SIZE, SIZE], data).map_err(|e| e.to_string())?;
        let out = self.plan.run(tvec!(input.into())).map_err(|e| e.to_string())?;
        out.iter()
            .map(|t| t.to_plain_array_view::<f32>().map(|v| v.iter().copied().collect()).map_err(|e| e.to_string()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuyv_and_gray_convert_to_bgrx() {
        let mut f = Frame::default();
        assert!(to_bgrx(FrameFormat::YUYV, &[235, 128, 16, 128], 2, 1, &mut f));
        assert_eq!(f.px, [255, 255, 255, 255, 0, 0, 0, 255]);
        assert!(to_bgrx(FrameFormat::GRAY, &[7, 9], 2, 1, &mut f));
        assert_eq!(f.px, [7, 7, 7, 255, 9, 9, 9, 255]);
        assert!(!to_bgrx(FrameFormat::NV12, &[0; 3], 2, 2, &mut f));
    }

    #[test]
    fn unfuse_splits_fused_convolutions() {
        let fused = NodeProto {
            name: "c".into(),
            op_type: "FusedConv".into(),
            domain: "com.microsoft".into(),
            input: vec!["x".into(), "w".into()],
            output: vec!["y".into()],
            attribute: vec![
                AttributeProto { name: "activation".into(), s: b"Clip".to_vec(), ..Default::default() },
                AttributeProto { name: "activation_params".into(), floats: vec![0.0, 6.0], ..Default::default() },
            ],
            ..Default::default()
        };
        let mut proto = ModelProto {
            graph: Some(tract_onnx::pb::GraphProto { node: vec![fused], ..Default::default() }),
            ..Default::default()
        };
        unfuse(&mut proto);
        let g = proto.graph.unwrap();
        let ops: Vec<&str> = g.node.iter().map(|n| n.op_type.as_str()).collect();
        assert_eq!(ops, ["Conv", "Clip"]);
        assert_eq!(g.node[1].input, ["c_conv", "c_min", "c_max"]);
        assert_eq!(g.node[1].output, ["y"]);
        assert_eq!(g.initializer.len(), 2);
    }
}
