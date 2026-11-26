use crate::Worklet;

pub struct Handle {
    worklet: Worklet,
    message: Vec<u8>,
}

#[unsafe(no_mangle)]
pub extern "C" fn mixer_new(rate: u32, inputs: u32, outputs: u32) -> *mut Handle {
    match Worklet::new(rate, inputs as usize, outputs as usize) {
        Ok(worklet) => Box::into_raw(Box::new(Handle {
            worklet,
            message: Vec::new(),
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_free(handle: *mut Handle) {
    drop(unsafe { Box::from_raw(handle) });
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_input(handle: *mut Handle, index: u32) -> *mut f32 {
    let handle = unsafe { &mut *handle };
    handle
        .worklet
        .input(index as usize)
        .map_or(std::ptr::null_mut(), |audio| audio.as_mut_ptr())
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_output(handle: *mut Handle, index: u32) -> *const f32 {
    let handle = unsafe { &*handle };
    handle
        .worklet
        .output(index as usize)
        .map_or(std::ptr::null(), |audio| audio.as_ptr())
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_process(handle: *mut Handle) {
    unsafe { &mut *handle }.worklet.process();
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_message(handle: *mut Handle, len: u32) -> *mut u8 {
    let handle = unsafe { &mut *handle };
    handle.message.resize(len as usize, 0);
    handle.message.as_mut_ptr()
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_message_ptr(handle: *mut Handle) -> *const u8 {
    unsafe { &*handle }.message.as_ptr()
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_request(handle: *mut Handle) -> u32 {
    let handle = unsafe { &mut *handle };
    let answer = handle.worklet.answer(&handle.message);
    handle.message = answer.into_bytes();
    handle.message.len() as u32
}

/// # Safety
/// `handle` comes from `mixer_new` and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mixer_maintain(handle: *mut Handle) -> u32 {
    let handle = unsafe { &mut *handle };
    let notices = handle.worklet.maintain();
    handle.message = serde_json::to_vec(&notices).expect("strings always serialize");
    handle.message.len() as u32
}
