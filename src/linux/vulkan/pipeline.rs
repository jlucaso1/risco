use super::{
    device::{Result, create},
    ffi as vk,
};
use crate::{
    Camera, Vertex,
    linux::{FAR, HALF_HEIGHT, NEAR, half_width},
};
use std::ptr::null;

pub(super) type Matrix = [[f32; 4]; 4];

pub(super) fn screen([w, h]: [i32; 2]) -> Matrix {
    [
        [2. / w as f32, 0., 0., 0.],
        [0., 2. / h as f32, 0., 0.],
        [0., 0., -0.5, 0.],
        [-1., -1., 0.5, 1.],
    ]
}

pub(super) fn perspective([w, h]: [i32; 2], camera: Camera) -> Matrix {
    let (s, c) = camera.pitch_degrees.to_radians().sin_cos();
    let d = camera.distance;
    // Match the GL frustum at near 1 and far 64. Vulkan flips Y and clips Z to [0,w].
    let z = (FAR / (FAR - NEAR)) as f32;
    let y = (NEAR / HALF_HEIGHT) as f32;
    [
        [(NEAR / half_width(w, h)) as f32, 0., 0., 0.],
        [0., -y * c, -s * z, -s],
        [0., y * s, -c * z, -c],
        [0., 0., (d - NEAR as f32) * z, d],
    ]
}

#[derive(Default)]
pub(super) struct Pipelines {
    device: vk::Device,
    pub pass: vk::RenderPass,
    pub layout: vk::PipelineLayout,
    pub flat: vk::Pipeline,
    pub world: vk::Pipeline,
}

impl Pipelines {
    pub fn new(device: vk::Device, format: u32, extent: vk::Extent2D) -> Result<Self> {
        let mut pipelines = Self {
            device,
            ..Default::default()
        };
        pipelines.pass = render_pass(device, format)?;
        let range = vk::PushConstantRange {
            stage_flags: vk::SHADER_STAGE_VERTEX_BIT,
            size: size_of::<Matrix>() as u32,
            ..Default::default()
        };
        let info = vk::PipelineLayoutCreateInfo {
            push_constant_range_count: 1,
            p_push_constant_ranges: &range,
            ..Default::default()
        };
        pipelines.layout =
            create(|out| unsafe { vk::create_pipeline_layout(device, &info, null(), out) })?;
        let vertex = Shader::new(device, include_bytes!("scene.vert.spv"))?;
        let fragment = Shader::new(device, include_bytes!("scene.frag.spv"))?;
        let stages = [
            vertex.stage(vk::SHADER_STAGE_VERTEX_BIT),
            fragment.stage(vk::SHADER_STAGE_FRAGMENT_BIT),
        ];
        pipelines.flat = pipelines.build(&stages, extent, false)?;
        pipelines.world = pipelines.build(&stages, extent, true)?;
        Ok(pipelines)
    }

    fn build(
        &self,
        stages: &[vk::PipelineShaderStageCreateInfo; 2],
        extent: vk::Extent2D,
        world: bool,
    ) -> Result<vk::Pipeline> {
        let binding = vk::VertexInputBindingDescription {
            stride: size_of::<Vertex>() as u32,
            ..Default::default()
        };
        let attributes = [
            vk::VertexInputAttributeDescription {
                format: vk::FORMAT_R32G32B32_SFLOAT,
                ..Default::default()
            },
            vk::VertexInputAttributeDescription {
                location: 1,
                offset: std::mem::offset_of!(Vertex, color) as u32,
                format: vk::FORMAT_R8G8B8A8_UNORM,
                ..Default::default()
            },
        ];
        let input = vk::PipelineVertexInputStateCreateInfo {
            vertex_binding_description_count: 1,
            p_vertex_binding_descriptions: &binding,
            vertex_attribute_description_count: 2,
            p_vertex_attribute_descriptions: attributes.as_ptr(),
            ..Default::default()
        };
        let assembly = vk::PipelineInputAssemblyStateCreateInfo {
            topology: vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
            ..Default::default()
        };
        let viewport = vk::Viewport {
            width: extent.width as f32,
            height: extent.height as f32,
            max_depth: 1.,
            ..Default::default()
        };
        let scissor = vk::Rect2D {
            extent,
            ..Default::default()
        };
        let view = vk::PipelineViewportStateCreateInfo {
            viewport_count: 1,
            p_viewports: &viewport,
            scissor_count: 1,
            p_scissors: &scissor,
            ..Default::default()
        };
        let raster = vk::PipelineRasterizationStateCreateInfo {
            line_width: 1.,
            ..Default::default()
        };
        let samples = vk::PipelineMultisampleStateCreateInfo {
            rasterization_samples: vk::SAMPLE_COUNT_1_BIT,
            ..Default::default()
        };
        let depth = vk::PipelineDepthStencilStateCreateInfo {
            depth_test_enable: world as u32,
            depth_write_enable: world as u32,
            depth_compare_op: vk::COMPARE_OP_LESS,
            ..Default::default()
        };
        let blend = vk::PipelineColorBlendAttachmentState {
            blend_enable: (!world) as u32,
            src_color_blend_factor: vk::BLEND_FACTOR_SRC_ALPHA,
            dst_color_blend_factor: vk::BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            src_alpha_blend_factor: vk::BLEND_FACTOR_SRC_ALPHA,
            dst_alpha_blend_factor: vk::BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
            color_write_mask: 0xf,
            ..Default::default()
        };
        let color = vk::PipelineColorBlendStateCreateInfo {
            attachment_count: 1,
            p_attachments: &blend,
            ..Default::default()
        };
        let info = vk::GraphicsPipelineCreateInfo {
            stage_count: 2,
            p_stages: stages.as_ptr(),
            p_vertex_input_state: &input,
            p_input_assembly_state: &assembly,
            p_viewport_state: &view,
            p_rasterization_state: &raster,
            p_multisample_state: &samples,
            p_depth_stencil_state: &depth,
            p_color_blend_state: &color,
            layout: self.layout,
            render_pass: self.pass,
            ..Default::default()
        };
        create(|out| unsafe {
            vk::create_graphics_pipelines(self.device, Default::default(), 1, &info, null(), out)
        })
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        if self.device.0.is_null() {
            return;
        }
        unsafe {
            vk::destroy_pipeline(self.device, self.world, null());
            vk::destroy_pipeline(self.device, self.flat, null());
            vk::destroy_pipeline_layout(self.device, self.layout, null());
            vk::destroy_render_pass(self.device, self.pass, null());
        }
    }
}

struct Shader(vk::Device, vk::ShaderModule);
impl Shader {
    fn new<const N: usize>(device: vk::Device, bytes: &[u8; N]) -> Result<Self> {
        const {
            assert!(N.is_multiple_of(4));
        }
        #[repr(align(4))]
        struct Words<const M: usize>([u8; M]);
        let code = Words(*bytes);
        let info = vk::ShaderModuleCreateInfo {
            code_size: N,
            p_code: code.0.as_ptr().cast(),
            ..Default::default()
        };
        let module = create(|out| unsafe { vk::create_shader_module(device, &info, null(), out) })?;
        Ok(Self(device, module))
    }
    fn stage(&self, stage: u32) -> vk::PipelineShaderStageCreateInfo {
        vk::PipelineShaderStageCreateInfo {
            stage,
            module: self.1,
            p_name: c"main".as_ptr(),
            ..Default::default()
        }
    }
}
impl Drop for Shader {
    fn drop(&mut self) {
        unsafe {
            vk::destroy_shader_module(self.0, self.1, null());
        }
    }
}

fn render_pass(device: vk::Device, format: u32) -> Result<vk::RenderPass> {
    let color = vk::AttachmentDescription {
        format,
        samples: vk::SAMPLE_COUNT_1_BIT,
        load_op: vk::ATTACHMENT_LOAD_OP_CLEAR,
        store_op: vk::ATTACHMENT_STORE_OP_STORE,
        stencil_load_op: vk::ATTACHMENT_LOAD_OP_DONT_CARE,
        stencil_store_op: vk::ATTACHMENT_STORE_OP_DONT_CARE,
        initial_layout: vk::IMAGE_LAYOUT_UNDEFINED,
        final_layout: vk::IMAGE_LAYOUT_PRESENT_SRC,
        ..Default::default()
    };
    let depth = vk::AttachmentDescription {
        format: vk::FORMAT_D16_UNORM,
        store_op: vk::ATTACHMENT_STORE_OP_DONT_CARE,
        final_layout: vk::IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        ..color
    };
    let attachments = [color, depth];
    let color_ref = vk::AttachmentReference {
        attachment: 0,
        layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    };
    let depth_ref = vk::AttachmentReference {
        attachment: 1,
        layout: vk::IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    };
    let subpass = vk::SubpassDescription {
        pipeline_bind_point: vk::PIPELINE_BIND_POINT_GRAPHICS,
        color_attachment_count: 1,
        p_color_attachments: &color_ref,
        p_depth_stencil_attachment: &depth_ref,
        ..Default::default()
    };
    // All images share one transient depth attachment on the same graphics queue.
    let tests =
        vk::PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | vk::PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
    let dependency = vk::SubpassDependency {
        src_subpass: u32::MAX,
        dst_subpass: 0,
        src_stage_mask: tests | vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        dst_stage_mask: tests | vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        src_access_mask: vk::ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
        dst_access_mask: vk::ACCESS_COLOR_ATTACHMENT_WRITE_BIT
            | vk::ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT
            | vk::ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT,
        ..Default::default()
    };
    let info = vk::RenderPassCreateInfo {
        attachment_count: 2,
        p_attachments: attachments.as_ptr(),
        subpass_count: 1,
        p_subpasses: &subpass,
        dependency_count: 1,
        p_dependencies: &dependency,
        ..Default::default()
    };
    create(|out| unsafe { vk::create_render_pass(device, &info, null(), out) })
}
