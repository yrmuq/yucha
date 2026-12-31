// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Hardware OpenGL libmpv renderer with SDF rounded corners for both windows.

use super::mpv::{Api, GetProcAddress, Handle, OpenGlFbo, Param};
use eframe::glow::{self, HasContext as _};
use std::{
    ffi::{c_int, c_void},
    ptr,
};

pub(super) fn hardware_decoding(vendor: &str, renderer: &str) -> (&'static str, &'static str) {
    let name = format!("{vendor} {renderer}").to_ascii_lowercase();
    if ["llvmpipe", "softpipe", "swrast", "swiftshader", "software"]
        .iter()
        .any(|word| name.contains(word))
    {
        return ("no", "no");
    }
    if name.contains("nvidia") {
        return ("nvdec,nvdec-copy", "cuda");
    }
    if name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "amd" | "ati" | "radeon" | "intel"))
    {
        return ("vaapi,vaapi-copy", "vaapi");
    }
    ("auto-safe", "auto")
}

pub(super) fn parse_mpv_version(raw: &str) -> Option<(u32, u32)> {
    let mut digits = raw
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    let major = digits.next()?.parse().ok()?;
    let minor = digits.next()?.parse().ok()?;
    Some((major, minor))
}

struct BlitProgram {
    program: glow::Program,
    vao: glow::VertexArray,
    u_tex: Option<glow::UniformLocation>,
    u_window_px: Option<glow::UniformLocation>,
    u_radius_px: Option<glow::UniformLocation>,
}

impl BlitProgram {
    unsafe fn create(gl: &glow::Context) -> Option<Self> {
        let header = if gl.version().is_embedded {
            "#version 300 es\nprecision mediump float;\n"
        } else {
            "#version 330 core\n"
        };
        let vert_src = format!(
            "{header}
            out vec2 v_uv;
            void main() {{
                vec2 pos = vec2((gl_VertexID == 1) ? 3.0 : -1.0, (gl_VertexID == 2) ? 3.0 : -1.0);
                v_uv = 0.5 * (pos + 1.0);
                gl_Position = vec4(pos, 0.0, 1.0);
            }}"
        );
        let frag_src = format!(
            "{header}
            in vec2 v_uv;
            out vec4 frag_color;
            uniform sampler2D u_tex;
            uniform vec2 u_window_px;
            uniform float u_radius_px;
            void main() {{
                vec3 rgb = texture(u_tex, v_uv).rgb;
                float alpha = 1.0;
                if (u_radius_px > 0.0) {{
                    vec2 half_win = 0.5 * u_window_px;
                    vec2 p = gl_FragCoord.xy - half_win;
                    vec2 q = abs(p) - (half_win - vec2(u_radius_px));
                    float dist = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_radius_px;
                    alpha = clamp(0.5 - dist, 0.0, 1.0);
                }}
                frag_color = vec4(rgb * alpha, alpha);
            }}"
        );
        // SAFETY: called on the active GL thread during PaintCallback.
        unsafe {
            let program = gl.create_program().ok()?;
            let vert = gl.create_shader(glow::VERTEX_SHADER).ok()?;
            gl.shader_source(vert, &vert_src);
            gl.compile_shader(vert);
            if !gl.get_shader_compile_status(vert) {
                gl.delete_shader(vert);
                gl.delete_program(program);
                return None;
            }
            let frag = gl.create_shader(glow::FRAGMENT_SHADER).ok()?;
            gl.shader_source(frag, &frag_src);
            gl.compile_shader(frag);
            if !gl.get_shader_compile_status(frag) {
                gl.delete_shader(vert);
                gl.delete_shader(frag);
                gl.delete_program(program);
                return None;
            }
            gl.attach_shader(program, vert);
            gl.attach_shader(program, frag);
            gl.link_program(program);
            gl.detach_shader(program, vert);
            gl.detach_shader(program, frag);
            gl.delete_shader(vert);
            gl.delete_shader(frag);
            if !gl.get_program_link_status(program) {
                gl.delete_program(program);
                return None;
            }
            let Some(vao) = gl.create_vertex_array().ok() else {
                gl.delete_program(program);
                return None;
            };
            let u_tex = gl.get_uniform_location(program, "u_tex");
            let u_window_px = gl.get_uniform_location(program, "u_window_px");
            let u_radius_px = gl.get_uniform_location(program, "u_radius_px");
            Some(Self {
                program,
                vao,
                u_tex,
                u_window_px,
                u_radius_px,
            })
        }
    }

    unsafe fn destroy(self, gl: &glow::Context) {
        // SAFETY: called on the active GL thread.
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.program);
        }
    }
}

pub(super) struct GlState {
    api: &'static Api,
    render: Handle,
    _proc_box: Option<Box<GetProcAddress>>,
    fbo: Option<glow::Framebuffer>,
    tex: Option<glow::Texture>,
    fbo_size: [i32; 2],
    blit: Option<BlitProgram>,
    has_frame: bool,
    failed: bool,
}

// SAFETY: GlState is behind a Mutex and GL operations run strictly inside
// egui_glow's PaintCallback and App::on_exit on the thread owning the GL context.
unsafe impl Send for GlState {}

impl GlState {
    pub fn new(api: &'static Api, render: Handle, proc_box: Box<GetProcAddress>) -> Self {
        Self {
            api,
            render,
            _proc_box: Some(proc_box),
            fbo: None,
            tex: None,
            fbo_size: [0, 0],
            blit: None,
            has_frame: false,
            failed: false,
        }
    }

    pub fn has_frame(&self) -> bool {
        self.has_frame
    }

    pub fn clear_frame(&mut self) {
        self.has_frame = false;
    }

    pub fn paint(
        &mut self,
        gl: &glow::Context,
        info: egui::PaintCallbackInfo,
        intermediate_fbo: Option<glow::Framebuffer>,
        radius: u8,
    ) {
        if self.render.is_null() || self.failed {
            return;
        }
        let vp = info.viewport_in_pixels();
        if vp.width_px < 16 || vp.height_px < 16 {
            return;
        }
        // SAFETY: invoked inside egui_glow's PaintCallback with the shared GL context current.
        unsafe {
            let max_side = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE).clamp(16, 4096);
            let w = vp.width_px.min(max_side);
            let h = vp.height_px.min(max_side);
            if self.blit.is_none() {
                self.blit = BlitProgram::create(gl);
                if self.blit.is_none() {
                    self.failed = true;
                    return;
                }
            }
            let size_changed = self.fbo_size != [w, h] || self.fbo.is_none() || self.tex.is_none();
            if size_changed && !self.ensure_target(gl, w, h) {
                gl.bind_framebuffer(glow::FRAMEBUFFER, intermediate_fbo);
                self.failed = true;
                return;
            }
            let fbo_id = self.fbo.map(|f| f.0.get() as c_int).unwrap_or_default();
            let flags = (self.api.mpv_render_context_update)(self.render);
            let new_frame = (flags & 1) != 0;
            if new_frame || size_changed || !self.has_frame {
                gl.disable(glow::SCISSOR_TEST);
                gl.bind_framebuffer(glow::FRAMEBUFFER, self.fbo);
                gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
                let mut fbo_param = OpenGlFbo {
                    fbo: fbo_id,
                    w,
                    h,
                    internal_format: 0,
                };
                let mut flip_y: c_int = 1;
                let mut params = [
                    Param(3, ptr::from_mut(&mut fbo_param).cast::<c_void>()),
                    Param(4, ptr::from_mut(&mut flip_y).cast::<c_void>()),
                    Param(0, ptr::null_mut()),
                ];
                let code = (self.api.mpv_render_context_render)(self.render, params.as_mut_ptr());
                if code >= 0 {
                    if new_frame {
                        (self.api.mpv_render_context_report_swap)(self.render);
                    }
                    self.has_frame = true;
                }
                gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                let version = gl.version();
                if version.major > 3
                    || (version.major == 3 && (version.is_embedded || version.minor >= 3))
                {
                    gl.bind_sampler(0, None);
                }
            }
            // Restore egui's target framebuffer and draw the cached GPU texture with rounded corners.
            gl.bind_framebuffer(glow::FRAMEBUFFER, intermediate_fbo);
            if !self.has_frame {
                return;
            }
            let clip = info.clip_rect_in_pixels();
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            );
            gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::STENCIL_TEST);
            gl.color_mask(true, true, true, true);
            gl.enable(glow::BLEND);
            gl.blend_equation_separate(glow::FUNC_ADD, glow::FUNC_ADD);
            gl.blend_func_separate(
                glow::ONE,
                glow::ONE_MINUS_SRC_ALPHA,
                glow::ONE_MINUS_DST_ALPHA,
                glow::ONE,
            );
            if let Some(blit) = &self.blit {
                gl.use_program(Some(blit.program));
                gl.bind_vertex_array(Some(blit.vao));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, self.tex);
                gl.uniform_1_i32(blit.u_tex.as_ref(), 0);
                gl.uniform_2_f32(
                    blit.u_window_px.as_ref(),
                    info.screen_size_px[0] as f32,
                    info.screen_size_px[1] as f32,
                );
                gl.uniform_1_f32(
                    blit.u_radius_px.as_ref(),
                    f32::from(radius) * info.pixels_per_point,
                );
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.bind_vertex_array(None);
                gl.use_program(None);
            }
        }
    }

    unsafe fn ensure_target(&mut self, gl: &glow::Context, w: i32, h: i32) -> bool {
        // SAFETY: called on the active GL thread.
        unsafe {
            let fbo = match self.fbo {
                Some(f) => f,
                None => match gl.create_framebuffer() {
                    Ok(f) => {
                        self.fbo = Some(f);
                        f
                    }
                    Err(_) => return false,
                },
            };
            let tex = match self.tex {
                Some(t) => t,
                None => match gl.create_texture() {
                    Ok(t) => {
                        self.tex = Some(t);
                        t
                    }
                    Err(_) => return false,
                },
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(tex),
                0,
            );
            let complete =
                gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            gl.bind_texture(glow::TEXTURE_2D, None);
            if complete {
                self.fbo_size = [w, h];
            }
            complete
        }
    }

    pub fn destroy(&mut self, gl: Option<&glow::Context>) {
        // SAFETY: called from App::on_exit while the GL context is current.
        unsafe {
            if let Some(gl) = gl {
                if let Some(blit) = self.blit.take() {
                    blit.destroy(gl);
                }
                if let Some(fbo) = self.fbo.take() {
                    gl.delete_framebuffer(fbo);
                }
                if let Some(tex) = self.tex.take() {
                    gl.delete_texture(tex);
                }
            }
            if !self.render.is_null() {
                (self.api.mpv_render_context_set_update_callback)(
                    self.render,
                    None,
                    ptr::null_mut(),
                );
                if gl.is_some() {
                    (self.api.mpv_render_context_free)(self.render);
                }
                self.render = ptr::null_mut();
            }
        }
        self._proc_box = None;
        self.has_frame = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_string_selects_expected_hardware_decoder() {
        assert_eq!(
            hardware_decoding("Mesa", "llvmpipe (LLVM 18.1)"),
            ("no", "no")
        );
        assert_eq!(
            hardware_decoding("NVIDIA Corporation", "NVIDIA GeForce RTX 4080"),
            ("nvdec,nvdec-copy", "cuda")
        );
        assert_eq!(
            hardware_decoding("AMD", "AMD Radeon RX 7900 XT"),
            ("vaapi,vaapi-copy", "vaapi")
        );
        assert_eq!(
            hardware_decoding("Intel", "Mesa Intel(R) Arc Graphics"),
            ("vaapi,vaapi-copy", "vaapi")
        );
        assert_eq!(
            hardware_decoding("Unknown", "Custom GPU"),
            ("auto-safe", "auto")
        );
    }

    #[test]
    fn parses_libmpv_major_minor_version() {
        assert_eq!(parse_mpv_version("mpv v0.41.0"), Some((0, 41)));
        assert_eq!(parse_mpv_version("mpv 0.39.0-git"), Some((0, 39)));
        assert_eq!(parse_mpv_version("unknown"), None);
    }
}
