use super::windows::Job;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::{Command, ExitStatus},
    ptr,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE},
        Threading::{
            CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
            WaitForSingleObject,
        },
    },
};

pub(super) fn check(command: &Command, timeout: Duration) -> Result<Option<ExitStatus>> {
    if !Path::new(command.get_program())
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Ok(None);
    }

    let job = Job::new()?;
    // Older hosts or unsupported console handles can still use the in-job worker.
    // Fall back only if process creation has yet to succeed.
    let Some(process) = spawn(command, &job)? else {
        return Ok(None);
    };
    if cfg!(debug_assertions) && env::var_os("ANYDOCK_TEST_CHECK_LAUNCH").is_some() {
        eprintln!("Compatibility check started directly in its Windows job");
    }
    let milliseconds = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    let result = unsafe { WaitForSingleObject(process.as_raw_handle(), milliseconds) };
    drop(job);
    match result {
        WAIT_OBJECT_0 => {
            let mut code = 0;
            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                return Err(io::Error::last_os_error()).context("read compatibility exit status");
            }
            Ok(Some(ExitStatus::from_raw(code)))
        }
        WAIT_TIMEOUT => {
            unsafe { WaitForSingleObject(process.as_raw_handle(), 1000) };
            bail!("check timed out after {} seconds", timeout.as_secs())
        }
        _ => Err(io::Error::last_os_error()).context("wait for the compatibility check"),
    }
}

fn spawn(command: &Command, job: &Job) -> Result<Option<OwnedHandle>> {
    let stdin = File::open("NUL")?;
    let streams = [
        stdin.as_raw_handle(),
        unsafe { GetStdHandle(STD_OUTPUT_HANDLE) },
        unsafe { GetStdHandle(STD_ERROR_HANDLE) },
    ];
    let Ok(inherited) = streams
        .into_iter()
        .map(inheritable)
        .collect::<io::Result<Vec<_>>>()
    else {
        return Ok(None);
    };
    let handles: Vec<_> = inherited.iter().map(AsRawHandle::as_raw_handle).collect();
    let jobs = [job.handle()];
    let mut attrs = Attributes::new()?;
    if attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs).is_err()
        || attrs
            .set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)
            .is_err()
    {
        return Ok(None);
    }

    let executable = wide(command.get_program())?;
    let mut args = Vec::new();
    for arg in std::iter::once(command.get_program()).chain(command.get_args()) {
        if !args.is_empty() {
            args.push(u16::from(b' '));
        }
        let encoded = wide(arg)?;
        write_arg(&mut args, &encoded[..encoded.len() - 1]);
    }
    args.push(0);
    let cwd = command
        .get_current_dir()
        .map(|dir| wide(dir.as_os_str()))
        .transpose()?;
    let Some(vars) = environment(command)? else {
        return Ok(None);
    };
    let startup = STARTUPINFOEXW {
        lpAttributeList: attrs.raw(),
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: handles[2],
            ..Default::default()
        },
    };
    let mut info = PROCESS_INFORMATION::default();
    let created = unsafe {
        CreateProcessW(
            executable.as_ptr(),
            args.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            vars.as_ptr().cast(),
            cwd.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            &startup.StartupInfo,
            &mut info,
        )
    };
    if created == 0 {
        return Ok(None);
    }
    unsafe {
        drop(OwnedHandle::from_raw_handle(info.hThread));
        Ok(Some(OwnedHandle::from_raw_handle(info.hProcess)))
    }
}

fn inheritable(handle: HANDLE) -> io::Result<OwnedHandle> {
    let mut copy = ptr::null_mut();
    let current = unsafe { GetCurrentProcess() };
    if unsafe {
        DuplicateHandle(
            current,
            handle,
            current,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

fn wide(value: &OsStr) -> Result<Vec<u16>> {
    let mut utf16: Vec<_> = value.encode_wide().collect();
    ensure!(
        !utf16.contains(&0),
        "process string contains a null character"
    );
    utf16.push(0);
    Ok(utf16)
}

fn write_arg(out: &mut Vec<u16>, arg: &[u16]) {
    let (quote, slash) = (u16::from(b'"'), u16::from(b'\\'));
    out.push(quote);
    let mut slashes = 0;
    for &ch in arg {
        if ch == slash {
            slashes += 1;
            continue;
        }
        let count = if ch == quote {
            2 * slashes + 1
        } else {
            slashes
        };
        out.extend(std::iter::repeat_n(slash, count));
        out.push(ch);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n(slash, 2 * slashes));
    out.push(quote);
}

fn environment(command: &Command) -> Result<Option<Vec<u16>>> {
    // Leave case folding of non-ASCII keys to std's Windows process setup.
    let inherited: Vec<_> = env::vars_os().collect();
    if inherited
        .iter()
        .any(|(name, _)| !name.as_encoded_bytes().is_ascii())
    {
        return Ok(None);
    }
    let key = |name: &OsStr| name.to_string_lossy().to_ascii_uppercase();
    let mut vars: BTreeMap<_, _> = inherited
        .into_iter()
        .map(|(name, value)| (key(&name), (name, value)))
        .collect();
    for (name, value) in command.get_envs() {
        if !name.as_encoded_bytes().is_ascii() {
            return Ok(None);
        }
        match value {
            Some(value) => vars.insert(key(name), (name.to_owned(), value.to_owned())),
            None => vars.remove(&key(name)),
        };
    }
    let mut block = Vec::new();
    for (name, value) in vars.into_values() {
        let mut field: OsString = name;
        field.push("=");
        field.push(value);
        block.extend(wide(&field)?);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(Some(block))
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 2, 0, &mut bytes) };
        let mut space = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        if unsafe { InitializeProcThreadAttributeList(space.as_mut_ptr().cast(), 2, 0, &mut bytes) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(space))
    }

    fn raw(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    fn set(&mut self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
        if unsafe {
            UpdateProcThreadAttribute(
                self.raw(),
                0,
                attribute as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.raw()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_arguments_keep_quotes_and_trailing_backslashes() {
        let original = r#"C:\folder with "quote"\"#;
        let mut output = Vec::new();
        write_arg(&mut output, &original.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            String::from_utf16(&output).unwrap(),
            r#""C:\folder with \"quote\"\\""#
        );
    }
}
