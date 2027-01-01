// What a crash says before the process goes: a library that aborts often says nothing itself (NVIDIA's driver, LUCH-EP),
// and the report then only names the signal. Each frame as "module+offset symbol", on stderr, which luchd keeps.
#include <dlfcn.h>
#include <execinfo.h>

static void crash_said(int sig) {
    alarm(2); // a lock the crash left held must not keep a dead show on
    void *at[14];
    int n = backtrace(at, 14);
    dprintf(2, "luch-kms: crashed with signal %d in thread %d at:", sig, (int)gettid());
    for (int i = 1; i < n; i++) { // 0 is this function
        Dl_info in;
        if (!dladdr(at[i], &in) || !in.dli_fname) { dprintf(2, " %p", at[i]); continue; }
        const char *base = strrchr(in.dli_fname, '/');
        dprintf(2, " %s+0x%lx%s%s", base ? base + 1 : in.dli_fname, (unsigned long)((char *)at[i] - (char *)in.dli_fbase),
                in.dli_sname ? " " : "", in.dli_sname ? in.dli_sname : "");
        if (i + 1 < n) dprintf(2, ";");
    }
    dprintf(2, "\n");
    raise(sig); // the default again (SA_RESETHAND): the same end and core dump as without this
}

/// Has the signals of a process' own fault said (crash_said) before they end it.
void luch_kms_say_crashes(void) {
    void *warm[1];
    backtrace(warm, 1); // loads what it needs now, not in a broken process
    struct sigaction a = { .sa_handler = crash_said, .sa_flags = SA_RESETHAND | SA_NODEFER };
    const int fault[] = { SIGABRT, SIGSEGV, SIGBUS, SIGILL, SIGFPE };
    for (size_t i = 0; i < sizeof fault / sizeof *fault; i++) sigaction(fault[i], &a, NULL);
}
