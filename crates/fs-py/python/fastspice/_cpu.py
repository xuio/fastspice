"""x86-64 CPU baseline check before the native module is imported.

Every x86-64 build of fastspice targets x86-64-v3 (hardware FMA), so on an older CPU importing
`fastspice._native` would kill the interpreter with an illegal instruction. This module runs in
pure Python first and raises an ImportError with a readable message instead. It never executes a
v3 instruction itself:

- Windows: the `cpuid`/`xgetbv` instructions from a few bytes of machine code in a VirtualAlloc'd
  page (the exact v3 feature list); if that fails, IsProcessorFeaturePresent(AVX2).
- Linux: the `flags` line of /proc/cpuinfo.
- macOS: the `machdep.cpu.*features` sysctl strings.

If the check cannot decide (unknown OS, unreadable sources) it lets the import proceed.
`FASTSPICE_SKIP_CPU_CHECK=1` skips it (for a CPU the check misjudges).
"""
from __future__ import annotations

import os
import platform
import sys

#: x86-64-v3 = v2 + these (Linux /proc/cpuinfo names; `abm` is LZCNT).
#: `osxsave` is deliberately not required: it is a dynamic CPUID bit that newer kernels no
#: longer list (Linux 6.18 does not), so requiring it rejected capable CPUs. The OS side is
#: covered by the kernel itself: Linux only reports `avx` (and avx2/fma/f16c, which depend on
#: it in the kernel's cpuid-deps table) while it manages the AVX register state with XSAVE;
#: booting with `noxsave`, or a hypervisor that hides XSAVE, clears them.
V3_FLAGS = ("avx", "avx2", "bmi1", "bmi2", "f16c", "fma", "abm", "movbe")

MESSAGE = (
    "fastspice: this build needs an x86-64-v3 CPU (AVX2, FMA, BMI1/2; Intel Haswell or AMD "
    "Excavator/Zen and later, with an OS that enables AVX). This CPU or virtual machine does not "
    "provide {missing}, so the native engine cannot be loaded (it would stop the interpreter with "
    "an illegal instruction). Set FASTSPICE_SKIP_CPU_CHECK=1 to try anyway."
)


def is_x86_64() -> bool:
    return platform.machine().lower() in ("x86_64", "amd64", "x64")


def missing_from_linux_flags(flags: set[str]) -> list[str]:
    """v3 features absent from a /proc/cpuinfo flag set."""
    return [f for f in V3_FLAGS if f not in flags]


def missing_from_cpuid(leaf1_ecx: int, xcr0: int, leaf7_ebx: int, ext1_ecx: int,
                       max_leaf: int, max_ext: int) -> list[str]:
    """v3 features absent from raw cpuid/xgetbv registers (same bits as fs-cli's gate)."""
    miss = []
    for name, bit in (("fma", 12), ("movbe", 22), ("osxsave", 27), ("avx", 28), ("f16c", 29)):
        if not (leaf1_ecx >> bit) & 1:
            miss.append(name)
    if (leaf1_ecx >> 27) & 1 and (xcr0 & 6) != 6:
        miss.append("os-ymm-state")
    if max_leaf < 7:
        miss += ["bmi1", "avx2", "bmi2"]
    else:
        for name, bit in (("bmi1", 3), ("avx2", 5), ("bmi2", 8)):
            if not (leaf7_ebx >> bit) & 1:
                miss.append(name)
    if max_ext < 0x80000001 or not (ext1_ecx >> 5) & 1:
        miss.append("lzcnt")
    return miss


def missing_from_macos(features: str, leaf7: str, ext: str) -> list[str]:
    """v3 features absent from machdep.cpu.{features,leaf7_features,extfeatures}."""
    have = set(features.upper().split()) | set(leaf7.upper().split()) | set(ext.upper().split())
    want = {"AVX1.0": "avx", "AVX2": "avx2", "BMI1": "bmi1", "BMI2": "bmi2", "F16C": "f16c",
            "FMA": "fma", "LZCNT": "lzcnt", "MOVBE": "movbe", "OSXSAVE": "osxsave"}
    return [v for k, v in want.items() if k not in have]


def _linux() -> list[str] | None:
    try:
        with open("/proc/cpuinfo", encoding="ascii", errors="replace") as f:
            for line in f:
                if line.startswith("flags"):
                    return missing_from_linux_flags(set(line.split(":", 1)[1].split()))
    except OSError:
        return None
    return None


def _macos() -> list[str] | None:
    import ctypes
    import ctypes.util
    try:
        libc = ctypes.CDLL(ctypes.util.find_library("c"))
    except OSError:
        return None

    def sysctl(name: str) -> str | None:
        size = ctypes.c_size_t(0)
        if libc.sysctlbyname(name.encode(), None, ctypes.byref(size), None, 0) != 0:
            return None
        buf = ctypes.create_string_buffer(size.value)
        if libc.sysctlbyname(name.encode(), buf, ctypes.byref(size), None, 0) != 0:
            return None
        return buf.value.decode("ascii", "replace")

    f, l7, ext = (sysctl("machdep.cpu." + n) for n in ("features", "leaf7_features", "extfeatures"))
    if f is None:
        return None
    return missing_from_macos(f, l7 or "", ext or "")


# Win64 ABI machine code. cpuid(leaf=ecx, subleaf=edx, out=r8 -> eax, ebx, ecx, edx):
#   push rbx; mov eax, ecx; mov ecx, edx; cpuid; mov [r8], eax; mov [r8+4], ebx;
#   mov [r8+8], ecx; mov [r8+12], edx; pop rbx; ret
_CPUID = bytes.fromhex("53 89c8 89d1 0fa2 418900 41895804 41894808 4189500c 5b c3")
# xgetbv(index=ecx) -> eax:  xgetbv; ret   (called only when OSXSAVE is set)
_XGETBV = bytes.fromhex("0f01d0 c3")


def _windows() -> list[str] | None:
    import ctypes
    from ctypes import wintypes
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    try:
        k32.VirtualAlloc.restype = ctypes.c_void_p
        k32.VirtualAlloc.argtypes = (ctypes.c_void_p, ctypes.c_size_t, wintypes.DWORD, wintypes.DWORD)
        k32.VirtualFree.argtypes = (ctypes.c_void_p, ctypes.c_size_t, wintypes.DWORD)
        mem = k32.VirtualAlloc(None, 4096, 0x3000, 0x40)  # MEM_COMMIT|MEM_RESERVE, RWX
        if not mem:
            raise OSError("VirtualAlloc")
        try:
            ctypes.memmove(mem, _CPUID, len(_CPUID))
            ctypes.memmove(mem + 64, _XGETBV, len(_XGETBV))
            regs = (ctypes.c_uint32 * 4)()
            cpuid_fn = ctypes.CFUNCTYPE(None, ctypes.c_uint32, ctypes.c_uint32,
                                        ctypes.POINTER(ctypes.c_uint32))(mem)
            xgetbv_fn = ctypes.CFUNCTYPE(ctypes.c_uint32, ctypes.c_uint32)(mem + 64)

            def cpuid(leaf: int, sub: int = 0) -> tuple[int, int, int, int]:
                cpuid_fn(leaf, sub, regs)
                return tuple(regs)

            max_leaf = cpuid(0)[0]
            ecx1 = cpuid(1)[2]
            xcr0 = xgetbv_fn(0) if (ecx1 >> 27) & 1 else 0
            ebx7 = cpuid(7)[1] if max_leaf >= 7 else 0
            max_ext = cpuid(0x80000000)[0]
            ecx_e1 = cpuid(0x80000001)[2] if max_ext >= 0x80000001 else 0
            return missing_from_cpuid(ecx1, xcr0, ebx7, ecx_e1, max_leaf, max_ext)
        finally:
            k32.VirtualFree(ctypes.c_void_p(mem), 0, 0x8000)  # MEM_RELEASE
    except Exception:  # noqa: BLE001 - fall back to the coarse OS query
        try:
            return [] if k32.IsProcessorFeaturePresent(40) else ["avx2"]  # PF_AVX2_...
        except Exception:  # noqa: BLE001
            return None


def missing_features() -> list[str] | None:
    """v3 features this CPU lacks ([] = all present; None = could not tell)."""
    if not is_x86_64():
        return []
    if sys.platform.startswith("linux"):
        return _linux()
    if sys.platform == "darwin":
        return _macos()
    if sys.platform == "win32":
        return _windows()
    return None


def check() -> None:
    """Raise ImportError if this x86-64 CPU cannot run the v3 native module."""
    if os.environ.get("FASTSPICE_SKIP_CPU_CHECK") == "1":
        return
    miss = missing_features()
    if miss:
        raise ImportError(MESSAGE.format(missing=", ".join(miss)))
