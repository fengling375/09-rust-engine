use std::collections::VecDeque;
use std::time::{Duration, Instant};

use engine_ipc::ExternalSlotDescriptor;
use engine_render_sdk::wgpu;
use engine_render_sdk::{RENDER_COLOR_FORMAT, RENDER_DEPTH_FORMAT, SharedSurfaceRing};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_FENCE_FLAG_SHARED, D3D12_HEAP_FLAG_SHARED,
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_MEMORY_POOL_UNKNOWN,
    D3D12_MESSAGE_SEVERITY_CORRUPTION, D3D12_MESSAGE_SEVERITY_ERROR,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Fence, ID3D12InfoQueue,
    ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::core::{HSTRING, Interface};

const RING_LEN: usize = 3;
const RETIRE_GRACE: Duration = Duration::from_millis(350);

struct RingSlot {
    wgpu_texture: wgpu::Texture,
    color_view: wgpu::TextureView,
    _raw_resource: ID3D12Resource,
    shared_handle: HANDLE,
    handle_name: String,
}

// SAFETY: DX12 COM pointers & Win32 NT HANDLEs are thread-safe to move across threads when externally synchronized.
unsafe impl Send for RingSlot {}

impl Drop for RingSlot {
    fn drop(&mut self) {
        if !self.shared_handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.shared_handle);
            }
        }
    }
}

struct RingGeneration {
    generation: u64,
    width: u32,
    height: u32,
    slots: Vec<RingSlot>,
    _depth_texture: wgpu::Texture,
    depth_view: wgpu::TextureView,
    fence: ID3D12Fence,
    fence_handle: HANDLE,
    fence_name: String,
    fence_value: u64,
}

unsafe impl Send for RingGeneration {}

impl Drop for RingGeneration {
    fn drop(&mut self) {
        if !self.fence_handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.fence_handle);
            }
        }
    }
}

pub struct Dx12GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_name: String,
    pub validation_enabled: bool,
}

pub fn create_dx12_gpu_context(enable_validation: bool) -> Result<Dx12GpuContext, String> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::DX12;
    desc.flags = if enable_validation {
        wgpu::InstanceFlags::VALIDATION | wgpu::InstanceFlags::DEBUG
    } else {
        wgpu::InstanceFlags::empty()
    };

    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .map_err(|e| format!("failed to find DX12 adapter: {e}"))?;

    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("engine_host_dx12_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    }))
    .map_err(|e| format!("failed to request DX12 device: {e}"))?;

    Ok(Dx12GpuContext {
        device,
        queue,
        adapter_name: info.name,
        validation_enabled: enable_validation,
    })
}

pub struct DxgiSharedSurfaceRing {
    pid: u32,
    current: RingGeneration,
    next_slot_idx: usize,
    frame_seq: u64,
    latest: Option<ExternalSlotDescriptor>,
    /// Previous generations kept alive briefly after resize so `editor_gpui`
    /// never hits a closed handle while switching generations (zero black frames).
    retired: VecDeque<(Instant, RingGeneration)>,
}

impl DxgiSharedSurfaceRing {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Result<Self, String> {
        let pid = std::process::id();
        let current = allocate_generation(device, pid, 1, width.max(16), height.max(16))?;
        Ok(Self {
            pid,
            current,
            next_slot_idx: 0,
            frame_seq: 0,
            latest: None,
            retired: VecDeque::new(),
        })
    }

    fn sweep_retired(&mut self) {
        let now = Instant::now();
        while let Some((retired_at, _)) = self.retired.front() {
            if now.duration_since(*retired_at) >= RETIRE_GRACE {
                self.retired.pop_front();
            } else {
                break;
            }
        }
    }
}

fn allocate_generation(
    device: &wgpu::Device,
    pid: u32,
    generation: u64,
    width: u32,
    height: u32,
) -> Result<RingGeneration, String> {
    let hal_device = unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }
        .ok_or_else(|| "wgpu Device is not running on DX12 backend".to_string())?;
    let raw_dev = hal_device.raw_device();

    let heap_props = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };

    let res_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: width as u64,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
            | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
    };

    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };

    let mut slots = Vec::with_capacity(RING_LEN);
    for idx in 0..RING_LEN {
        let mut raw_res: Option<ID3D12Resource> = None;
        unsafe {
            raw_dev.CreateCommittedResource(
                &heap_props,
                D3D12_HEAP_FLAG_SHARED,
                &res_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut raw_res,
            )
        }
        .map_err(|e| format!("CreateCommittedResource({width}x{height}, slot {idx}) failed: {e}"))?;

        let raw_res = raw_res.ok_or_else(|| "CreateCommittedResource returned null".to_string())?;
        let handle_name = format!(r"Local\rust_engine_tex_{pid}_{generation}_{idx}");
        let h_name = HSTRING::from(&handle_name);

        let shared_handle = unsafe {
            raw_dev.CreateSharedHandle(&raw_res, None, GENERIC_ALL.0, &h_name)
        }
        .map_err(|e| format!("CreateSharedHandle({handle_name}) failed: {e}"))?;

        let hal_tex = unsafe {
            wgpu_hal::dx12::Device::texture_from_raw(
                raw_res.clone(),
                RENDER_COLOR_FORMAT,
                wgpu::TextureDimension::D2,
                extent,
                1,
                1,
                None,
            )
        };

        let wgpu_tex = unsafe {
            device.create_texture_from_hal::<wgpu_hal::api::Dx12>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("dxgi_shared_ring_slot"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: RENDER_COLOR_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::wgt::TextureUses::PRESENT,
                false,
            )
        };

        let color_view = wgpu_tex.create_view(&wgpu::TextureViewDescriptor::default());
        slots.push(RingSlot {
            wgpu_texture: wgpu_tex,
            color_view,
            _raw_resource: raw_res,
            shared_handle,
            handle_name,
        });
    }

    let fence: ID3D12Fence = unsafe { raw_dev.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }
        .map_err(|e| format!("CreateFence(SHARED) failed: {e}"))?;
    let fence_name = format!(r"Local\rust_engine_fence_{pid}_{generation}");
    let fence_hname = HSTRING::from(&fence_name);
    let fence_handle = unsafe {
        raw_dev.CreateSharedHandle(&fence, None, GENERIC_ALL.0, &fence_hname)
    }
    .map_err(|e| format!("CreateSharedHandle({fence_name}) failed: {e}"))?;

    let depth_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("dxgi_ring_depth"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: RENDER_DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth_view = depth_texture.create_view(&wgpu::TextureViewDescriptor::default());

    Ok(RingGeneration {
        generation,
        width,
        height,
        slots,
        _depth_texture: depth_texture,
        depth_view,
        fence,
        fence_handle,
        fence_name,
        fence_value: 0,
    })
}

impl SharedSurfaceRing for DxgiSharedSurfaceRing {
    fn size(&self) -> (u32, u32) {
        (self.current.width, self.current.height)
    }

    fn generation(&self) -> u64 {
        self.current.generation
    }

    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) -> Result<(), String> {
        let w = width.clamp(16, 4096);
        let h = height.clamp(16, 4096);
        if w == self.current.width && h == self.current.height {
            return Ok(());
        }

        // Wait for active GPU work before retiring the previous generation.
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let next_gen = self.current.generation + 1;
        let new_ring = allocate_generation(device, self.pid, next_gen, w, h)?;
        let old_ring = std::mem::replace(&mut self.current, new_ring);
        self.retired.push_back((Instant::now(), old_ring));
        self.next_slot_idx = 0;

        // Bound retired backlog during rapid 30s continuous drag-resize.
        while self.retired.len() > 6 {
            self.retired.pop_front();
        }
        self.sweep_retired();
        Ok(())
    }

    fn acquire_next_slot(
        &mut self,
    ) -> (&wgpu::Texture, &wgpu::TextureView, &wgpu::TextureView, u32) {
        self.sweep_retired();
        let idx = self.next_slot_idx % self.current.slots.len();
        self.next_slot_idx = (idx + 1) % self.current.slots.len();
        let slot = &self.current.slots[idx];
        (
            &slot.wgpu_texture,
            &slot.color_view,
            &self.current.depth_view,
            idx as u32,
        )
    }

    fn signal_after_submit(
        &mut self,
        device: &wgpu::Device,
        render_version: &str,
    ) -> Result<ExternalSlotDescriptor, String> {
        let slot_idx = (self.next_slot_idx + self.current.slots.len() - 1) % self.current.slots.len();
        self.current.fence_value += 1;
        let fence_val = self.current.fence_value;
        self.frame_seq += 1;

        let hal_device = unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }
            .ok_or_else(|| "DX12 hal device missing".to_string())?;
        unsafe {
            hal_device
                .raw_queue()
                .Signal(&self.current.fence, fence_val)
        }
        .map_err(|e| format!("ID3D12CommandQueue::Signal failed: {e}"))?;

        let slot = &self.current.slots[slot_idx];
        let desc = ExternalSlotDescriptor {
            pid: self.pid,
            generation: self.current.generation,
            slot_index: slot_idx as u32,
            width: self.current.width,
            height: self.current.height,
            texture_handle_name: slot.handle_name.clone(),
            texture_handle_raw: slot.shared_handle.0 as usize as u64,
            fence_handle_name: self.current.fence_name.clone(),
            fence_handle_raw: self.current.fence_handle.0 as usize as u64,
            fence_value: fence_val,
            frame_seq: self.frame_seq,
            render_version: render_version.to_string(),
        };
        self.latest = Some(desc.clone());
        Ok(desc)
    }

    fn latest_descriptor(&self) -> Option<ExternalSlotDescriptor> {
        self.latest.clone()
    }

    fn validation_error_count(&self, device: &wgpu::Device) -> u64 {
        let Some(hal_device) = (unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }) else {
            return 0;
        };
        let Ok(info_queue) = hal_device.raw_device().cast::<ID3D12InfoQueue>() else {
            return 0;
        };
        unsafe {
            let total = info_queue.GetNumStoredMessagesAllowedByRetrievalFilter();
            let mut errors = 0u64;
            for i in 0..total {
                let mut len = 0usize;
                if info_queue.GetMessage(i, None, &mut len).is_ok() && len > 0 {
                    let mut buf = vec![0u8; len];
                    let msg_ptr =
                        buf.as_mut_ptr() as *mut windows::Win32::Graphics::Direct3D12::D3D12_MESSAGE;
                    if info_queue.GetMessage(i, Some(msg_ptr), &mut len).is_ok() {
                        let sev = (*msg_ptr).Severity;
                        if sev == D3D12_MESSAGE_SEVERITY_ERROR
                            || sev == D3D12_MESSAGE_SEVERITY_CORRUPTION
                        {
                            errors += 1;
                        }
                    }
                }
            }
            errors
        }
    }
}
