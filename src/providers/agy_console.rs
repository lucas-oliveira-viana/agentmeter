//! Run agy with a headless console. Its `usage` command starts another agy.exe;
//! CREATE_NO_WINDOW only hides the first process and leaves that child free to
//! request a visible Windows Terminal window.

use std::ffi::c_void;
use std::io::{self, Read};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
};
use windows::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

fn io_error(error: windows::core::Error) -> io::Error {
    io::Error::other(error.to_string())
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn pipe() -> io::Result<(Handle, Handle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    unsafe { CreatePipe(&mut read, &mut write, None, 0) }.map_err(io_error)?;
    Ok((Handle(read), Handle(write)))
}

struct PseudoConsole(HPCON);

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        unsafe {
            ClosePseudoConsole(self.0);
        }
    }
}

struct AttributeList {
    _storage: Vec<usize>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl AttributeList {
    fn new(console: HPCON) -> io::Result<Self> {
        let mut bytes = 0;
        // The first call reports the required buffer size through `bytes`.
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut bytes);
        }
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let ptr = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        unsafe { InitializeProcThreadAttributeList(Some(ptr), 1, None, &mut bytes) }
            .map_err(io_error)?;
        let list = Self { _storage: storage, ptr };
        unsafe {
            UpdateProcThreadAttribute(
                list.ptr,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                // This attribute takes the HPCON value as a pointer, not &HPCON.
                Some(console.0 as *const c_void),
                size_of::<HPCON>(),
                None,
                None,
            )
        }
        .map_err(io_error)?;
        Ok(list)
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.ptr);
        }
    }
}

pub(super) struct Output {
    pub stdout: Vec<u8>,
    pub exit_code: u32,
}

pub(super) fn run(exe: &Path) -> io::Result<Output> {
    let (input_read, _input_write) = pipe()?;
    let (output_read, output_write) = pipe()?;
    let (stdout_read, stdout_write) = pipe()?;
    let stdin = std::fs::File::open("NUL")?;
    let stderr = std::fs::OpenOptions::new().write(true).open("NUL")?;
    let stdin_handle = HANDLE(stdin.as_raw_handle());
    let stderr_handle = HANDLE(stderr.as_raw_handle());
    for handle in [stdin_handle, stdout_write.0, stderr_handle] {
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
            .map_err(io_error)?;
    }
    let console = PseudoConsole(
        unsafe { CreatePseudoConsole(COORD { X: 320, Y: 80 }, input_read.0, output_write.0, 0) }
            .map_err(io_error)?,
    );
    // The pseudoconsole holds its own copies of these pipe ends.
    drop(input_read);
    drop(output_write);
    let attributes = AttributeList::new(console.0)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // Keep JSON on a regular pipe while the inherited console stays headless.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdin_handle;
    startup.StartupInfo.hStdOutput = stdout_write.0;
    startup.StartupInfo.hStdError = stderr_handle;
    startup.lpAttributeList = attributes.ptr;

    let path: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut command = vec![b'"' as u16];
    command.extend(exe.as_os_str().encode_wide());
    command.extend("\" usage --json".encode_utf16());
    command.push(0);
    let mut info = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(path.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            EXTENDED_STARTUPINFO_PRESENT,
            None,
            PCWSTR::null(),
            &startup.StartupInfo,
            &mut info,
        )
    }
    .map_err(io_error)?;
    drop(stdout_write);
    drop(stdin);
    drop(stderr);
    let process = Handle(info.hProcess);
    let thread = Handle(info.hThread);
    drop(thread);

    // Drain concurrently: ConPTY can block the child when its output pipe fills.
    let owned = unsafe { OwnedHandle::from_raw_handle(output_read.0.0 as *mut c_void) };
    std::mem::forget(output_read);
    let console_reader = std::thread::spawn(move || {
        let mut file = std::fs::File::from(owned);
        let mut output = Vec::new();
        file.read_to_end(&mut output)?;
        Ok::<_, io::Error>(output)
    });
    let stdout_owned = unsafe { OwnedHandle::from_raw_handle(stdout_read.0.0) };
    std::mem::forget(stdout_read);
    let stdout_reader = std::thread::spawn(move || {
        let mut file = std::fs::File::from(stdout_owned);
        let mut output = Vec::new();
        file.read_to_end(&mut output)?;
        Ok::<_, io::Error>(output)
    });
    let wait = unsafe { WaitForSingleObject(process.0, INFINITE) };
    let mut exit_code = 0;
    let status = if wait == WAIT_OBJECT_0 {
        unsafe { GetExitCodeProcess(process.0, &mut exit_code) }.map_err(io_error)
    } else {
        Err(io::Error::last_os_error())
    };
    drop(process);
    drop(attributes);
    drop(console);
    let _ = console_reader.join().map_err(|_| io::Error::other("agy console reader panicked"))??;
    let output = stdout_reader.join().map_err(|_| io::Error::other("agy output reader panicked"))??;
    status?;
    Ok(Output { stdout: output, exit_code })
}
