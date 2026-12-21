// Injected only into an isolated grading copy of streamline-wgpu's runtime.rs.
// Exercise the candidate's record_frame, not a reimplementation of its policy.
#[cfg(test)]
mod peerbench {
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;
    use wgpu::TextureFormat::{self, Depth32Float, Rg16Float};

    static TOKENS: AtomicU64 = AtomicU64::new(0);
    static SLEEPS: AtomicU64 = AtomicU64::new(0);
    static MARKERS: AtomicU64 = AtomicU64::new(0);
    static FAIL_NEXT: AtomicBool = AtomicBool::new(false);
    static MODES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    macro_rules! stub {
        ($name:ident($($t:ty),*)) => {
            unsafe extern "C" fn $name($(_: $t),*) -> SlResult { SL_RESULT_OK }
        };
    }
    stub!(init(*const Preferences, u64));
    stub!(stop());
    stub!(supported(Feature, *const AdapterInfo));
    stub!(lookup(Feature, *const c_char, *mut *mut c_void));
    stub!(constants(*const Constants, *const BaseStructure, *const ViewportHandle));
    stub!(tag(*const BaseStructure, *const ViewportHandle, *const ResourceTag, u32, *mut c_void));
    stub!(evaluate(Feature, *const BaseStructure, *const *const BaseStructure, u32, *mut c_void));
    stub!(vulkan(*const VulkanInfo));

    unsafe extern "C" fn token(out: *mut *mut BaseStructure, _: *const u32) -> SlResult {
        TOKENS.fetch_add(1, SeqCst);
        // The mock SDK only passes the token back to other fixture functions.
        static mut TOKEN: BaseStructure = BaseStructure::new(GUID_CONSTANTS, 1);
        unsafe { *out = &raw mut TOKEN };
        SL_RESULT_OK
    }
    unsafe extern "C" fn sleep(_: *const BaseStructure) -> SlResult {
        SLEEPS.fetch_add(1, SeqCst);
        SL_RESULT_OK
    }
    unsafe extern "C" fn marker(_: u32, _: *const BaseStructure) -> SlResult {
        MARKERS.fetch_add(1, SeqCst);
        SL_RESULT_OK
    }
    unsafe extern "C" fn options(_: *const ViewportHandle, opts: *const DlssGOptions) -> SlResult {
        // The real caller passes a live options struct for the duration of the call.
        let mode = unsafe { (*opts).mode };
        MODES.lock().unwrap().push(mode);
        u32::from(FAIL_NEXT.swap(false, SeqCst))
    }

    // Run with --test-threads=1: the SDK has one process-global session.
    fn setup() -> (wgpu::Device, wgpu::Queue) {
        for counter in [&TOKENS, &SLEEPS, &MARKERS] {
            counter.store(0, SeqCst);
        }
        FAIL_NEXT.store(false, SeqCst);
        MODES.lock().unwrap().clear();
        let core = CoreExports {
            _library: libloading::os::unix::Library::this().into(),
            sl_init: init,
            sl_shutdown: stop,
            sl_is_feature_supported: supported,
            sl_get_feature_function: lookup,
            sl_get_new_frame_token: token,
            sl_set_constants: constants,
            sl_set_tag_for_frame: tag,
            sl_evaluate_feature: evaluate,
            sl_set_vulkan_info: vulkan,
        };
        let features = FeatureExports {
            dlss_set_options: None,
            dlss_get_optimal_settings: None,
            dlss_d_set_options: None,
            dlss_d_get_optimal_settings: None,
            dlss_g_set_options: Some(options),
            dlss_g_get_state: None, // OPTIONAL_QUERY
            reflex_set_options: None,
            reflex_sleep: Some(sleep),
            pcl_set_marker: Some(marker),
        };
        let is_dx12 = false;
        let capabilities = FrameGenCapabilities {
            dlss_g_supported: true,
            max_generated_frames: 3,
            reflex_supported: true,
            ..Default::default()
        };
        let plugin_dir_wide = Vec::new();
        let project_id_c = CString::default();
        // INSERT_DEVICE_INITIALIZER
        *global_slot().lock().unwrap() = Some(sl);
        install_swapchain_interception();
        wgpu::Device::noop(&Default::default())
    }

    fn texture(device: &wgpu::Device, format: TextureFormat) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 8,
                    height: 8,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }
    fn frame(
        d: &wgpu::Device,
        index: u32,
        count: u32,
        render: [u32; 2],
        display: [u32; 2],
        mv: TextureFormat,
        depth: TextureFormat,
    ) -> FrameGenState {
        record_frame(
            index,
            count,
            &Constants::default(),
            &texture(d, depth),
            &texture(d, mv),
            &texture(d, TextureFormat::Rgba8Unorm),
            render,
            display,
            // OPTIONAL_BARRIER_ENCODER
            None,
        )
        .unwrap()
    }
    fn normal(d: &wgpu::Device, index: u32) -> FrameGenState {
        frame(d, index, 1, [4, 4], [8, 8], Rg16Float, Depth32Float)
    }
    fn modes() -> Vec<u32> {
        MODES.lock().unwrap().clone()
    }
    // INSERT_CHECKS_MODULE
}
