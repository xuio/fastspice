//! x86-64 CPU baseline gate (x86-64 builds target x86-64-v3 so that fma is one
//! hardware instruction). A v3 binary on an older CPU would die with an illegal instruction at
//! the first AVX/BMI/FMA instruction; this gate runs first in `main` and exits with a readable
//! message instead.
//!
//! The check must not itself execute a v3 instruction. Everything in this crate is compiled for
//! v3 (VEX-encoded moves, BMI shifts may appear in any compiled function), so the detection is a
//! hand-written assembly function (`global_asm!`: exactly the instructions below, nothing the
//! compiler chooses), and the failure path only calls into std (prebuilt for the x86-64
//! baseline). `main` is a two-call function (gate, then the real entry, never inlined). The
//! release script verifies the gate on a pre-AVX CPU model under emulation.
//!
//! x86-64-v3 = v2 + AVX, AVX2, BMI1, BMI2, F16C, FMA, LZCNT, MOVBE, OSXSAVE (and the OS must
//! save the YMM state: XCR0 bits 1 and 2).
//!
//! The WebAssembly builds with relaxed SIMD have the same kind of gate: their fma is
//! `f64x2.relaxed_madd`, which a host may compute unfused (other bits). `fs_libm::fma_ready`
//! decides once, here ([`NOT_FUSED`]).
#![allow(unsafe_code)] // one call into the assembly function below

/// True when the CPU has everything x86-64-v3 code may use (always true on other ISAs and for
/// builds without AVX2).
pub fn baseline_ok() -> bool {
    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    {
        // SAFETY: `fastspice_x86_v3_ok` (global_asm below) takes no arguments, clobbers only
        // rax, rcx, rdx and r8 (caller-saved in the SysV and Win64 ABIs), saves rbx, and
        // returns 0 or 1 in eax per the C ABI.
        unsafe { fastspice_x86_v3_ok() != 0 }
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "avx2")))]
    true
}

/// The message for an older CPU (also used by the fs-py import check's wording).
pub const MESSAGE: &str = "fastspice: this build needs an x86-64-v3 CPU (AVX2, FMA, BMI1/2; Intel Haswell \
or AMD Excavator/Zen and later, with an OS that enables AVX). This CPU or virtual machine does \
not provide them, so the engine cannot run here (it would stop with an illegal instruction).\n";

/// Exit code of a relaxed-SIMD WebAssembly build on a host that does not fuse
/// `f64x2.relaxed_madd`. The npm package runs the plain build then (`probes.ts` `EXIT_NOT_FUSED`).
pub const NOT_FUSED: i32 = 7;

/// Exit with [`MESSAGE`] unless [`baseline_ok`]. Only std (baseline code) on the failure path.
/// A relaxed-SIMD WebAssembly build: exit with [`NOT_FUSED`] where its fma would not be exact
/// (`FASTSPICE_WASM_FMA=soft`, a diagnostic, acts as such a host).
#[inline(never)]
pub fn gate() {
    if cfg!(all(target_family = "wasm", target_feature = "relaxed-simd"))
        && (std::env::var_os("FASTSPICE_WASM_FMA").is_some_and(|v| v == "soft")
            || !fs_libm::fma_ready())
    {
        eprintln!(
            "fastspice: this WebAssembly build needs a host whose relaxed SIMD multiply-add is \
             fused; this one's is not, so the results would differ. Use the plain build \
             (fastspice.wasm)."
        );
        std::process::exit(NOT_FUSED);
    }
    if !baseline_ok() {
        use std::io::Write;
        let _ = std::io::stderr().write_all(MESSAGE.as_bytes());
        std::process::exit(2);
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
unsafe extern "C" {
    fn fastspice_x86_v3_ok() -> u32;
}

// cpuid leaf 1 ECX: FMA (12), MOVBE (22), OSXSAVE (27), AVX (28), F16C (29) = 0x3840_1000;
// XCR0: SSE and YMM state (bits 1, 2); leaf 7 EBX: BMI1 (3), AVX2 (5), BMI2 (8) = 0x128;
// leaf 0x8000_0001 ECX: LZCNT (5). Max leaves checked first.
#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
macro_rules! v3_asm {
    ($name:literal) => {
        core::arch::global_asm!(
            ".text",
            concat!(".globl ", $name),
            concat!($name, ":"),
            "push rbx",
            "xor eax, eax",
            "xor ecx, ecx",
            "cpuid",
            "cmp eax, 7",
            "jb 7f",
            "mov eax, 1",
            "xor ecx, ecx",
            "cpuid",
            "mov eax, ecx",
            "and eax, 0x38401000",
            "cmp eax, 0x38401000",
            "jne 7f",
            "xor ecx, ecx",
            "xgetbv",
            "and eax, 6",
            "cmp eax, 6",
            "jne 7f",
            "mov eax, 7",
            "xor ecx, ecx",
            "cpuid",
            "and ebx, 0x128",
            "cmp ebx, 0x128",
            "jne 7f",
            "mov eax, 0x80000000",
            "xor ecx, ecx",
            "cpuid",
            "cmp eax, 0x80000001",
            "jb 7f",
            "mov eax, 0x80000001",
            "xor ecx, ecx",
            "cpuid",
            "test ecx, 0x20",
            "jz 7f",
            "mov eax, 1",
            "pop rbx",
            "ret",
            "7:",
            "xor eax, eax",
            "pop rbx",
            "ret",
        );
    };
}

// Mach-O prefixes C symbols with an underscore.
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_vendor = "apple"
))]
v3_asm!("_fastspice_x86_v3_ok");
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    not(target_vendor = "apple")
))]
v3_asm!("fastspice_x86_v3_ok");

#[cfg(test)]
mod tests {
    #[test]
    fn baseline_ok_on_build_and_test_machines() {
        // every machine that runs this crate's tests runs v3 code already
        assert!(super::baseline_ok());
    }
}
