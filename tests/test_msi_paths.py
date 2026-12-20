"""Exercise the MSI staging step without a toolchain or downloads."""

import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path("clients/windows/packaging/build-msi.ps1")


def minimal_pe() -> bytes:
    """A PE file with no import tables. The build runs check_msi.py imports on
    the staged client before the download step, and that check must pass for the
    script to reach it, so the fixture has to be a PE the checker can read."""
    pe = 0x80
    data = bytearray(pe + 0x400)
    data[0:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, pe)  # e_lfanew
    data[pe : pe + 4] = b"PE\0\0"
    struct.pack_into("<H", data, pe + 6, 0)  # no section headers
    struct.pack_into("<H", data, pe + 24, 0x10B)  # optional-header magic: PE32
    # The data directories (import and delay-import tables) stay zero: nothing to import.
    return bytes(data)


@pytest.mark.skipif(sys.platform != "win32" and not shutil.which("pwsh"), reason="needs PowerShell")
@pytest.mark.parametrize("checkout", ["plain", "build[2026]"])
def test_msi_uses_literal_checkout_paths(tmp_path, checkout):
    root = tmp_path / checkout
    script = root / SCRIPT
    script.parent.mkdir(parents=True)
    repo = Path(__file__).resolve().parents[1]
    shutil.copyfile(repo / SCRIPT, script)
    # The build's import check runs check_msi.py from the checkout it sits in.
    checker = root / "scripts/ci/check_msi.py"
    checker.parent.mkdir(parents=True)
    shutil.copyfile(repo / "scripts/ci/check_msi.py", checker)
    pe = minimal_pe()
    exe = root / "clients/target/release/freefall-windows.exe"
    pet = root / "clients/target/release/freefall-pet.exe"
    exe.parent.mkdir(parents=True)
    exe.write_bytes(pe)
    pet.write_bytes(pe)
    stage = script.parent / "out/stage"
    stage.mkdir(parents=True)
    stale = stage / "stale.txt"
    stale.touch()

    command = r"""
    $ErrorActionPreference = 'Stop'
    function cargo {
        $global:LASTEXITCODE = 0
        $exe = Join-Path $env:CHECKOUT 'clients\target\release\freefall-windows.exe'
        @{ reason = 'compiler-artifact'; target = @{ name = 'freefall-windows' }; executable = $exe } |
            ConvertTo-Json -Compress
    }
    function Invoke-WebRequest { throw 'stopped before download' }
    try {
        $script = Join-Path $env:CHECKOUT 'clients\windows\packaging\build-msi.ps1'
        & $script -PythonUrl offline -PythonSha256 ('0' * 64)
    } catch {
        if ($_.Exception.Message -ne 'stopped before download') { throw }
        exit 0
    }
    exit 1
    """
    subprocess.run(
        [shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
        cwd=tmp_path,
        env={**os.environ, "CHECKOUT": str(root)},
        check=True,
        timeout=30,
    )
    assert not stale.exists()
    assert (stage / "bin" / exe.name).read_bytes() == pe
    assert (stage / "bin" / pet.name).read_bytes() == pe
