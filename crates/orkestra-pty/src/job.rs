//! Process tree of a terminal (Windows job object).
//!
//! Every terminal's program is put into its own job object right after it starts; the
//! processes it starts later join the same job. Closing the terminal terminates the whole
//! job, so no child or grandchild of the terminal stays alive (K6), and the close can be
//! verified by counting the job's live processes. The job also has "kill on close": if the
//! core itself dies, the terminal's processes do not stay behind.
//!
//! Limit: a process started in the few microseconds between the program's start and its
//! assignment to the job is not in the job. A shell starts nothing that early.

#[cfg(windows)]
mod imp {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_AFFINITY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessAffinityMask, IDLE_PRIORITY_CLASS, OpenProcess, PROCESS_SET_INFORMATION,
        PROCESS_SET_QUOTA, PROCESS_TERMINATE, SetPriorityClass, SetProcessAffinityMask,
    };

    pub struct Job(HANDLE);

    // SAFETY: a job handle may be used from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        /// New job with kill-on-close that holds process `pid`. None when Windows refuses.
        pub fn for_process(pid: u32) -> Option<Job> {
            // SAFETY: plain Win32 calls with valid arguments; every handle is checked.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let job = Job(job);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if proc.is_null() {
                    return None;
                }
                let ok = AssignProcessToJobObject(job.0, proc);
                CloseHandle(proc);
                if ok == 0 { None } else { Some(job) }
            }
        }

        /// Quiet mode: every process of the job (the program and everything it starts later)
        /// runs on one processor at idle priority. First as a job limit; when Windows refuses
        /// it (the priority limit may need a privilege), the root process `pid` is lowered
        /// directly and its children inherit both values. Returns how it was applied.
        pub fn apply_quiet(&self, pid: u32) -> Result<&'static str, String> {
            let cpu = one_cpu().ok_or("the processor mask of the core could not be read")?;
            // SAFETY: valid job handle; the struct is fully initialised and its size passed.
            unsafe {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags =
                    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_AFFINITY | JOB_OBJECT_LIMIT_PRIORITY_CLASS;
                info.BasicLimitInformation.Affinity = cpu;
                info.BasicLimitInformation.PriorityClass = IDLE_PRIORITY_CLASS;
                let ok = SetInformationJobObject(
                    self.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok != 0 {
                    return Ok("job");
                }
                let proc = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
                if proc.is_null() {
                    return Err(format!("process {pid} could not be opened to lower it"));
                }
                let a = SetPriorityClass(proc, IDLE_PRIORITY_CLASS);
                let b = SetProcessAffinityMask(proc, cpu);
                CloseHandle(proc);
                if a != 0 && b != 0 { Ok("process") } else { Err(format!("process {pid} could not be lowered")) }
            }
        }

        /// Total processor time (user + kernel) of every process that ever ran in the job,
        /// in 100-nanosecond units.
        pub fn cpu_time(&self) -> u64 {
            // SAFETY: the buffer is a valid, correctly sized struct.
            unsafe {
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                );
                if ok == 0 { 0 } else { (info.TotalUserTime + info.TotalKernelTime).max(0) as u64 }
            }
        }

        /// Number of live processes in the job.
        pub fn active(&self) -> u32 {
            // SAFETY: the buffer is a valid, correctly sized struct.
            unsafe {
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                );
                if ok == 0 { 0 } else { info.ActiveProcesses }
            }
        }

        /// Process ids of the live processes in the job (at most 256).
        pub fn pids(&self) -> Vec<u32> {
            const MAX: usize = 256;
            #[repr(C)]
            struct List {
                head: JOBOBJECT_BASIC_PROCESS_ID_LIST,
                rest: [usize; MAX - 1],
            }
            // SAFETY: the buffer is large enough for MAX ids and its size is passed.
            unsafe {
                let mut list: List = std::mem::zeroed();
                let ok = QueryInformationJobObject(
                    self.0,
                    JobObjectBasicProcessIdList,
                    &mut list as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<List>() as u32,
                    std::ptr::null_mut(),
                );
                if ok == 0 {
                    return Vec::new();
                }
                let n = (list.head.NumberOfProcessIdsInList as usize).min(MAX);
                let base = list.head.ProcessIdList.as_ptr();
                (0..n).map(|i| *base.add(i) as u32).collect()
            }
        }

        /// Terminate every process in the job and wait up to `wait` until none is alive.
        /// Returns the number still alive.
        pub fn terminate(&self, wait: Duration) -> u32 {
            // SAFETY: valid job handle.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
            let deadline = Instant::now() + wait;
            loop {
                let n = self.active();
                if n == 0 || Instant::now() >= deadline {
                    return n;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// The highest processor of this process's affinity mask, as a one-bit mask.
    fn one_cpu() -> Option<usize> {
        let (mut mine, mut system) = (0usize, 0usize);
        // SAFETY: pseudo handle of the current process; both out pointers are valid.
        let ok = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut mine, &mut system) };
        if ok == 0 || mine == 0 {
            return None;
        }
        Some(1usize << (usize::BITS - 1 - mine.leading_zeros()))
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this value and closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::time::Duration;
    pub struct Job;
    impl Job {
        pub fn for_process(_pid: u32) -> Option<Job> {
            None
        }
        pub fn active(&self) -> u32 {
            0
        }
        pub fn pids(&self) -> Vec<u32> {
            Vec::new()
        }
        pub fn terminate(&self, _wait: Duration) -> u32 {
            0
        }
        pub fn apply_quiet(&self, _pid: u32) -> Result<&'static str, String> {
            Err("quiet mode works only on Windows".into())
        }
        pub fn cpu_time(&self) -> u64 {
            0
        }
    }
}

pub use imp::Job;
