//! Rounded shapes drawn by one small shader: gradients, soft shadows, hatching
//! and the animated backdrop, with exact anti-aliasing at any size.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use egui::{Color32, LayerId, Painter, Rect, Rgba, Shape};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor};

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    rect: [f32; 4],
    /// radius, kind, border width, time
    params: [f32; 4],
    /// opacity, padding, two values that depend on the kind
    extra: [f32; 4],
    colors: [[f32; 4]; 3],
}

const STRIDE: u64 = size_of::<Instance>() as u64;
const FIRST_CAPACITY: u32 = 256;

struct Resources {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    capacity: u32,
    /// This frame's shapes, uploaded together: wgpu makes each upload costly.
    pending: Vec<Instance>,
    uploaded: bool,
    frame: u64,
}

/// Shapes painted directly after one another, drawn in one go. After every
/// callback egui sets up its own drawing state again, which costs more than
/// all the shapes themselves.
struct Batch {
    instances: Instances,
    frame: u64,
    /// Where these instances start in the frame's buffer, and how many.
    first: AtomicU32,
    count: AtomicU32,
}

type Instances = Arc<Mutex<Vec<Instance>>>;

/// The batch painted last, kept so the next shape can join it.
#[derive(Clone)]
struct Open {
    instances: Instances,
    frame: u64,
    layer: LayerId,
    clip: Rect,
    /// Index of the newest shape in the layer when this was last added to.
    index: usize,
}

impl CallbackTrait for Batch {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = resources.get_mut::<Resources>() else {
            return Vec::new();
        };
        if r.frame != self.frame {
            r.frame = self.frame;
            r.pending.clear();
            r.uploaded = false;
            let [w, h] = screen.size_in_pixels;
            let ppp = screen.pixels_per_point;
            let uniforms = [w as f32 / ppp, h as f32 / ppp, ppp, 0.0];
            queue.write_buffer(&r.uniforms, 0, bytemuck::cast_slice(&uniforms));
        }
        let instances = self
            .instances
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.first.store(r.pending.len() as u32, Ordering::Relaxed);
        self.count.store(instances.len() as u32, Ordering::Relaxed);
        r.pending.extend_from_slice(&instances);
        Vec::new()
    }

    /// Runs for every shape once all of them went through `prepare`.
    fn finish_prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = resources.get_mut::<Resources>() else {
            return Vec::new();
        };
        if !r.uploaded {
            r.uploaded = true;
            let count = r.pending.len() as u32;
            if count > r.capacity {
                r.capacity = count.next_power_of_two();
                r.instances = instance_buffer(device, r.capacity);
            }
            queue.write_buffer(&r.instances, 0, bytemuck::cast_slice(&r.pending));
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let first = self.first.load(Ordering::Relaxed);
        let count = self.count.load(Ordering::Relaxed);
        let Some(r) = resources.get::<Resources>() else {
            return;
        };
        let [w, h] = info.screen_size_px;
        pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &r.bind_group, &[]);
        pass.set_vertex_buffer(0, r.instances.slice(..));
        pass.draw(0..4, first..first + count);
    }
}

fn instance_buffer(device: &wgpu::Device, capacity: u32) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shapes"),
        size: u64::from(capacity) * STRIDE,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Must run once before anything here is painted.
pub fn install(state: &RenderState) {
    let resources = create(&state.device, state.target_format);
    state.renderer.write().callback_resources.insert(resources);
}

pub fn install_into(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    renderer: &mut egui_wgpu::Renderer,
) {
    renderer.callback_resources.insert(create(device, format));
}

fn create(device: &wgpu::Device, format: wgpu::TextureFormat) -> Resources {
    let shader = device.create_shader_module(wgpu::include_wgsl!("shapes.wgsl"));
    let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screen"),
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("shapes"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shapes"),
        layout: &layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniforms.as_entire_binding(),
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shapes"),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let attributes = wgpu::vertex_attr_array![
        0 => Float32x4, 1 => Float32x4, 2 => Float32x4,
        3 => Float32x4, 4 => Float32x4, 5 => Float32x4
    ];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shapes"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: STRIDE,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    Resources {
        pipeline,
        uniforms,
        bind_group,
        instances: instance_buffer(device, FIRST_CAPACITY),
        capacity: FIRST_CAPACITY,
        pending: Vec::new(),
        uploaded: false,
        frame: u64::MAX,
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Panel = 0,
    Backdrop = 1,
    Shadow = 2,
    Feature = 3,
    Hatch = 4,
    Glow = 5,
}

/// Straight (not premultiplied) gamma-space color, as the shader expects.
fn raw(color: Color32) -> [f32; 4] {
    color.to_srgba_unmultiplied().map(|c| f32::from(c) / 255.0)
}

fn push(painter: &Painter, rect: Rect, instance: Instance) {
    let pad = instance.extra[1];
    if !painter.clip_rect().intersects(rect.expand(pad)) || instance.extra[0] <= 0.0 {
        return;
    }
    let ctx = painter.ctx();
    let frame = ctx.cumulative_pass_nr();
    let (layer, clip) = (painter.layer_id(), painter.clip_rect());
    let key = egui::Id::unique("open-batch");
    // Taking a place in the layer shows whether anything was painted since.
    let place = painter.add(Shape::Noop);
    let open = ctx.data(|d| d.get_temp::<Open>(key)).filter(|open| {
        (open.frame, open.layer, open.clip, open.index + 1) == (frame, layer, clip, place.0)
    });
    let instances = open.map_or_else(
        || {
            let instances = Instances::default();
            let batch = Batch {
                instances: instances.clone(),
                frame,
                first: AtomicU32::new(0),
                count: AtomicU32::new(0),
            };
            // The rectangle only has to lie on screen; the shader positions
            // each shape itself.
            painter.set(
                place,
                Callback::new_paint_callback(ctx.viewport_rect(), batch),
            );
            instances
        },
        |open| open.instances,
    );
    instances
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(instance);
    ctx.data_mut(|d| {
        d.insert_temp(
            key,
            Open {
                instances,
                frame,
                layer,
                clip,
                index: place.0,
            },
        )
    });
}

fn instance(painter: &Painter, rect: Rect, radius: f32, kind: Kind) -> Instance {
    Instance {
        rect: [rect.min.x, rect.min.y, rect.max.x, rect.max.y],
        params: [radius, kind as u8 as f32, 0.0, 0.0],
        extra: [painter.opacity(), 1.0, 0.0, 0.0],
        colors: [[0.0; 4]; 3],
    }
}

/// A rounded rectangle with a vertical gradient and an inner border.
pub fn panel(painter: &Painter, rect: Rect, radius: f32, fill: [Color32; 2], border: Color32) {
    let mut i = instance(painter, rect, radius, Kind::Panel);
    i.params[2] = if border == Color32::TRANSPARENT {
        0.0
    } else {
        1.0
    };
    i.colors = [raw(fill[0]), raw(fill[1]), raw(border)];
    push(painter, rect, i);
}

/// The teal gradient behind everything. `reach` is the height in points over
/// which it fades into the page, `light` how pale its right side gets.
pub fn backdrop(painter: &Painter, rect: Rect, reach: f32, light: f32, time: f32, page: Color32) {
    let mut i = instance(painter, rect, 0.0, Kind::Backdrop);
    i.params[3] = time;
    i.extra[2] = reach;
    i.extra[3] = light;
    i.colors[0] = raw(page);
    push(painter, rect, i);
}

/// The dark highlight card.
pub fn feature(painter: &Painter, rect: Rect, radius: f32, time: f32) {
    let mut i = instance(painter, rect, radius, Kind::Feature);
    i.params[3] = time;
    push(painter, rect, i);
}

pub fn shadow(painter: &Painter, rect: Rect, radius: f32, drop: f32, blur: f32, color: Color32) {
    let rect = rect.translate(egui::vec2(0.0, drop));
    let mut i = instance(painter, rect, radius, Kind::Shadow);
    i.extra[1] = blur;
    i.extra[2] = blur;
    i.colors[0] = raw(color);
    push(painter, rect, i);
}

/// Diagonal stripes.
pub fn hatch(painter: &Painter, rect: Rect, radius: f32, fill: Color32, stripe: Color32) {
    let mut i = instance(painter, rect, radius, Kind::Hatch);
    i.colors = [raw(fill), raw(stripe), [0.0; 4]];
    push(painter, rect, i);
}

pub fn glow(painter: &Painter, center: egui::Pos2, radius: f32, color: Color32) {
    let rect = Rect::from_center_size(center, egui::Vec2::splat(radius * 2.0));
    let mut i = instance(painter, rect, radius, Kind::Glow);
    i.colors[0] = raw(color);
    push(painter, rect, i);
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let (a, b) = (a.to_array(), b.to_array());
    let t = t.clamp(0.0, 1.0);
    let c = |i: usize| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t).round() as u8;
    Color32::from_rgba_premultiplied(c(0), c(1), c(2), c(3))
}

/// The backdrop's color where nothing is drawn yet, for the window clear.
pub fn clear() -> [f32; 4] {
    Rgba::from(crate::theme::PAGE).to_array()
}
