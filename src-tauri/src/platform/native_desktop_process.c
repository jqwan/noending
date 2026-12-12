#include <Security/Security.h>
#include <bsm/libbsm.h>
#include <dlfcn.h>
#include <libproc.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/proc_info.h>
#include <sys/socket.h>
#include <sys/un.h>

// Kernel credentials belong to the connecting process. The audit-token query
// also checks the process incarnation instead of relying on a reusable PID.
int noending_native_desktop_socket_peer(int fd) {
    pid_t pid = 0;
    audit_token_t token;
    socklen_t pid_size = sizeof pid;
    socklen_t token_size = sizeof token;
    char path[PROC_PIDPATHINFO_MAXSIZE];
    if (getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &pid_size) != 0 ||
        pid_size != sizeof pid || pid <= 1 ||
        getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &token_size) != 0 ||
        token_size != sizeof token || audit_token_to_pid(token) != pid) {
        return 0;
    }
    // Resolve the macOS 11 API at runtime so older deployment targets can
    // still link. A missing audit-token check must deny the connection.
    typedef int (*audited_path_fn)(audit_token_t *, void *, uint32_t);
    audited_path_fn audited_path =
        (audited_path_fn)dlsym(RTLD_DEFAULT, "proc_pidpath_audittoken");
    return audited_path && audited_path(&token, path, sizeof path) > 0 ? pid : 0;
}

static SecCodeRef copy_guest(int pid) {
    CFNumberRef number = CFNumberCreate(NULL, kCFNumberIntType, &pid);
    if (!number) return NULL;
    const void *keys[] = {kSecGuestAttributePid};
    const void *values[] = {number};
    CFDictionaryRef attributes = CFDictionaryCreate(NULL, keys, values, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    SecCodeRef guest = NULL;
    if (attributes) {
        SecCodeCopyGuestWithAttributes(NULL, attributes, kSecCSDefaultFlags, &guest);
        CFRelease(attributes);
    }
    CFRelease(number);
    return guest;
}

bool noending_native_desktop_verify_code(int pid, const char *expression) {
    SecCodeRef guest = copy_guest(pid);
    CFStringRef text = CFStringCreateWithCString(NULL, expression, kCFStringEncodingUTF8);
    SecRequirementRef requirement = NULL;
    bool valid = guest && text &&
        SecRequirementCreateWithString(text, kSecCSDefaultFlags, &requirement) == errSecSuccess &&
        SecCodeCheckValidity(guest, kSecCSDefaultFlags, requirement) == errSecSuccess;
    if (guest) CFRelease(guest);
    if (requirement) CFRelease(requirement);
    if (text) CFRelease(text);
    return valid;
}

bool noending_native_desktop_resource_sealed(const unsigned char *bytes, size_t length,
    const char *path) {
    CFDataRef data = CFDataCreateWithBytesNoCopy(NULL, bytes, (CFIndex)length, kCFAllocatorNull);
    if (!data) return false;
    CFPropertyListRef seal = CFPropertyListCreateWithData(NULL, data,
        kCFPropertyListImmutable, NULL, NULL);
    CFRelease(data);
    if (!seal) return false;
    CFStringRef name = CFStringCreateWithCString(NULL, path, kCFStringEncodingUTF8);
    CFDictionaryRef files = CFGetTypeID(seal) == CFDictionaryGetTypeID()
        ? CFDictionaryGetValue(seal, CFSTR("files2")) : NULL;
    CFDictionaryRef resource = name && files && CFGetTypeID(files) == CFDictionaryGetTypeID()
        ? CFDictionaryGetValue(files, name) : NULL;
    bool sealed = false;
    if (resource && CFGetTypeID(resource) == CFDictionaryGetTypeID()) {
        CFDataRef hash = CFDictionaryGetValue(resource, CFSTR("hash2"));
        sealed = hash && CFGetTypeID(hash) == CFDataGetTypeID() &&
            CFDataGetLength(hash) == 32 &&
            !CFDictionaryContainsKey(resource, CFSTR("optional"));
    }
    if (name) CFRelease(name);
    CFRelease(seal);
    return sealed;
}

static bool signing_hash(SecCodeRef code, unsigned char hash[20], bool require_runtime, bool codex_runtime) {
    CFDictionaryRef info = NULL;
    if (SecCodeCopySigningInformation(code, kSecCSSigningInformation, &info) != errSecSuccess ||
        !info) return false;
    const CFStringRef exceptions[] = {
        CFSTR("com.apple.security.get-task-allow"),
        CFSTR("com.apple.security.cs.allow-dyld-environment-variables"),
        CFSTR("com.apple.security.cs.disable-library-validation"),
        CFSTR("com.apple.security.cs.allow-unsigned-executable-memory"),
        CFSTR("com.apple.security.cs.disable-executable-page-protection"),
        CFSTR("com.apple.security.cs.allow-jit"),
    };
    CFDictionaryRef entitlements = CFDictionaryGetValue(info, kSecCodeInfoEntitlementsDict);
    bool restricted = true;
    if (entitlements) {
        for (size_t i = 0; i < sizeof exceptions / sizeof *exceptions; ++i) {
            // Official Codex CLI embeds a JS runtime. This exception never
            // applies to NoEnding, its connector, or a desktop verifier.
            if (codex_runtime && (CFEqual(exceptions[i], CFSTR("com.apple.security.cs.allow-jit")) ||
                CFEqual(exceptions[i], CFSTR("com.apple.security.cs.allow-unsigned-executable-memory")))) continue;
            if (CFDictionaryContainsKey(entitlements, exceptions[i])) restricted = false;
        }
    }
    CFNumberRef number = CFDictionaryGetValue(info, kSecCodeInfoFlags);
    CFDataRef cdhash = CFDictionaryGetValue(info, kSecCodeInfoUnique);
    int32_t flags = 0;
    bool valid = restricted && number &&
        CFNumberGetValue(number, kCFNumberSInt32Type, &flags) &&
        (!require_runtime || (flags & kSecCodeSignatureRuntime)) && cdhash && CFDataGetLength(cdhash) == 20;
    if (valid) memcpy(hash, CFDataGetBytePtr(cdhash), 20);
    CFRelease(info);
    return valid;
}

bool noending_native_desktop_file_hash(const char *path, unsigned char hash[20]) {
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(NULL, (const UInt8 *)path,
        (CFIndex)strlen(path), false);
    if (!url) return false;
    SecStaticCodeRef code = NULL;
    bool valid = SecStaticCodeCreateWithPath(url, kSecCSDefaultFlags, &code) == errSecSuccess &&
        SecStaticCodeCheckValidity(code, kSecCSStrictValidate, NULL) == errSecSuccess &&
        signing_hash((SecCodeRef)code, hash, true, false);
    if (code) CFRelease(code);
    CFRelease(url);
    return valid;
}

bool noending_native_desktop_live_hash(int pid, unsigned char hash[20], bool require_runtime) {
    SecCodeRef guest = copy_guest(pid);
    bool valid = guest && SecCodeCheckValidity(guest, kSecCSDefaultFlags, NULL) == errSecSuccess &&
        signing_hash(guest, hash, require_runtime, false);
    if (guest) CFRelease(guest);
    return valid;
}

bool noending_codex_runtime(int pid) {
    unsigned char hash[20];
    SecCodeRef guest = copy_guest(pid);
    bool ok = guest && signing_hash(guest, hash, true, true);
    if (guest) CFRelease(guest);
    return ok;
}

struct stdio_endpoint {
    uint64_t own;
    uint64_t peer;
};

static bool read_endpoint(int pid, int fd, bool pipes, struct stdio_endpoint *endpoint) {
    if (pipes) {
        struct pipe_fdinfo pipe;
        if (proc_pidfdinfo(pid, fd, PROC_PIDFDPIPEINFO, &pipe, sizeof pipe) != sizeof pipe) return false;
        *endpoint = (struct stdio_endpoint){pipe.pipeinfo.pipe_handle, pipe.pipeinfo.pipe_peerhandle};
    } else {
        struct socket_fdinfo socket;
        if (proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, &socket, sizeof socket) != sizeof socket ||
            socket.psi.soi_family != AF_UNIX || socket.psi.soi_kind != SOCKINFO_UN) return false;
        *endpoint = (struct stdio_endpoint){socket.psi.soi_so, socket.psi.soi_proto.pri_un.unsi_conn_so};
    }
    return endpoint->own && endpoint->peer && endpoint->own != endpoint->peer;
}

static bool counterparts(const struct stdio_endpoint *left, const struct stdio_endpoint *right) {
    return left->own == right->peer && right->own == left->peer;
}

bool noending_native_desktop_match_stdio(int child, int parent, bool pipes) {
    struct stdio_endpoint input;
    struct stdio_endpoint output;
    if (!read_endpoint(child, 0, pipes, &input) || !read_endpoint(child, 1, pipes, &output) ||
        input.own == output.own) return false;
    int capacity = proc_pidinfo(parent, PROC_PIDLISTFDS, 0, NULL, 0);
    if (capacity <= 0 || capacity > 4 * 1024 * 1024) return false;
    struct proc_fdinfo *fds = malloc((size_t)capacity);
    if (!fds) return false;
    int length = proc_pidinfo(parent, PROC_PIDLISTFDS, 0, fds, capacity);
    bool matched_input = false;
    bool matched_output = false;
    uint32_t type = pipes ? PROX_FDTYPE_PIPE : PROX_FDTYPE_SOCKET;
    for (int i = 0; i < length / (int)sizeof *fds && !(matched_input && matched_output); ++i) {
        if (fds[i].proc_fdtype != type) continue;
        struct stdio_endpoint candidate;
        if (read_endpoint(parent, fds[i].proc_fd, pipes, &candidate)) {
            matched_input |= counterparts(&input, &candidate);
            matched_output |= counterparts(&output, &candidate);
        }
    }
    free(fds);
    return matched_input && matched_output;
}

// Identify the native record held open for writing by the signed CLI.
// Never take a PID or file path from the MCP caller. Recheck the vnode after
// opening it on the NoEnding side so a rename cannot substitute another file.
bool noending_external_cli_record(int pid, uint64_t dev, uint64_t ino,
                                  char *reported, size_t capacity) {
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
    if (bytes <= 0 || bytes > 4 * 1024 * 1024) return false;
    // The host can open additional files between sizing and copying its
    // descriptor list. Leave room for churn without relaxing the path match.
    bytes += 64 * (int)sizeof(struct proc_fdinfo);
    struct proc_fdinfo *fds = malloc((size_t)bytes);
    if (!fds) return false;
    int n = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, bytes);
    bool found = false;
    for (int i = 0; i < n / (int)sizeof(*fds); i++) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_VNODE) continue;
        struct vnode_fdinfowithpath info;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDVNODEPATHINFO, &info, sizeof info)
            != sizeof info || !(info.pfi.fi_openflags & 2 /* FWRITE */)) continue;
        if (dev != (uint32_t)info.pvip.vip_vi.vi_stat.vst_dev ||
            ino != info.pvip.vip_vi.vi_stat.vst_ino) continue;
        const char *p = info.pvip.vip_path;
        size_t length = strnlen(p, sizeof info.pvip.vip_path);
        if (!length || length >= sizeof info.pvip.vip_path || length >= capacity) continue;
        memcpy(reported, p, length + 1);
        found = true;
        break;
    }
    free(fds);
    return found;
}

bool noending_external_cli_cwd(int pid, char *path, size_t capacity) {
    struct proc_vnodepathinfo info;
    if (proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, 0, &info, sizeof info) != sizeof info) return false;
    const char *cwd = info.pvi_cdir.vip_path;
    size_t n = strnlen(cwd, sizeof info.pvi_cdir.vip_path);
    if (!n || n >= sizeof info.pvi_cdir.vip_path || n >= capacity) return false;
    memcpy(path, cwd, n + 1);
    return true;
}
