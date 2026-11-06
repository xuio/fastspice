"""Import-time x86-64-v3 check (fastspice/_cpu.py)."""
import pytest

from fastspice import _cpu

HASWELL = ("fpu sse sse2 ssse3 sse4_1 sse4_2 popcnt avx avx2 bmi1 bmi2 f16c fma abm movbe "
           "xsave osxsave").split()


def test_this_machine_passes():
    # the test machines run the native module already, so the check must accept them
    assert _cpu.missing_features() == []
    _cpu.check()


def test_linux_flags():
    assert _cpu.missing_from_linux_flags(set(HASWELL)) == []
    westmere = set(HASWELL) - {"avx", "avx2", "bmi1", "bmi2", "f16c", "fma", "abm", "movbe",
                               "osxsave"}
    assert _cpu.missing_from_linux_flags(westmere) == list(_cpu.V3_FLAGS)
    assert _cpu.missing_from_linux_flags(set(HASWELL) - {"fma"}) == ["fma"]


# a Zen flags line as Linux 6.18 prints it (modelled on the hypervisor host, kernel 6.18.45): the
# kernel no longer lists the dynamic `osxsave` bit, yet the CPU is x86-64-v3
ZEN_618 = ("fpu vme de pse tsc msr pae mce cx8 apic sep mtrr pge mca cmov pat pse36 clflush mmx "
           "fxsr sse sse2 ht syscall nx mmxext fxsr_opt pdpe1gb rdtscp lm constant_tsc rep_good "
           "nopl nonstop_tsc cpuid extd_apicid aperfmperf rapl pni pclmulqdq monitor ssse3 fma cx16 "
           "sse4_1 sse4_2 movbe popcnt aes xsave avx f16c rdrand lahf_lm cmp_legacy svm extapic "
           "cr8_legacy abm sse4a misalignsse 3dnowprefetch osvw skinit wdt tce topoext perfctr_core "
           "bmi1 avx2 smep bmi2 cqm rdt_a rdseed adx smap clflushopt clwb sha_ni xsaveopt xsavec "
           "xgetbv1 xsaves")


def _fake_cpuinfo(tmp_path, monkeypatch, flags):
    p = tmp_path / "cpuinfo"
    p.write_text(f"processor\t: 0\nvendor_id\t: AuthenticAMD\nflags\t\t: {flags}\n\n")
    real_open = open
    monkeypatch.setattr("builtins.open", lambda f, *a, **k: real_open(
        p if f == "/proc/cpuinfo" else f, *a, **k))


def test_linux_without_osxsave_passes(tmp_path, monkeypatch):
    assert "osxsave" not in ZEN_618.split()
    _fake_cpuinfo(tmp_path, monkeypatch, ZEN_618)
    assert _cpu._linux() == []


def test_linux_without_avx_state_fails(tmp_path, monkeypatch):
    # what the kernel reports when it does not manage the AVX state (noxsave): avx and its
    # dependents are gone, so the check still refuses
    gone = {"xsave", "avx", "avx2", "fma", "f16c", "xsaveopt", "xsavec", "xsaves"}
    _fake_cpuinfo(tmp_path, monkeypatch, " ".join(f for f in ZEN_618.split() if f not in gone))
    assert _cpu._linux() == ["avx", "avx2", "f16c", "fma"]


def test_cpuid_bits():
    ecx1 = (1 << 12) | (1 << 22) | (1 << 27) | (1 << 28) | (1 << 29)
    ebx7 = (1 << 3) | (1 << 5) | (1 << 8)
    assert _cpu.missing_from_cpuid(ecx1, 7, ebx7, 1 << 5, 0xD, 0x80000008) == []
    # AVX present but the OS does not save YMM state
    assert _cpu.missing_from_cpuid(ecx1, 1, ebx7, 1 << 5, 0xD, 0x80000008) == ["os-ymm-state"]
    # Sandy Bridge: AVX without AVX2/FMA/BMI/MOVBE/F16C/LZCNT
    snb = (1 << 27) | (1 << 28)
    assert _cpu.missing_from_cpuid(snb, 7, 0, 0, 0xD, 0x80000008) == [
        "fma", "movbe", "f16c", "bmi1", "avx2", "bmi2", "lzcnt"]
    assert "avx2" in _cpu.missing_from_cpuid(ecx1, 7, ebx7, 1 << 5, 6, 0x80000008)


def test_macos_strings():
    f = "FPU FMA CX16 MOVBE POPCNT XSAVE OSXSAVE AVX1.0 F16C"
    l7 = "BMI1 AVX2 SMEP BMI2 ERMS"
    assert _cpu.missing_from_macos(f, l7, "SYSCALL XD LZCNT RDTSCP") == []
    assert _cpu.missing_from_macos("FPU SSE4.2 AVX1.0 OSXSAVE", "", "LZCNT") == [
        "avx2", "bmi1", "bmi2", "f16c", "fma", "movbe"]


def test_check_raises_readably(monkeypatch):
    monkeypatch.delenv("FASTSPICE_SKIP_CPU_CHECK", raising=False)
    monkeypatch.setattr(_cpu, "missing_features", lambda: ["avx2", "fma"])
    with pytest.raises(ImportError, match="x86-64-v3 CPU.*avx2, fma"):
        _cpu.check()
    monkeypatch.setenv("FASTSPICE_SKIP_CPU_CHECK", "1")
    _cpu.check()
