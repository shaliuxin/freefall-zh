"""The MSI build's remapping flags are temporary, even when Cargo fails."""

import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path("clients/windows/packaging/build-msi.ps1")


def minimal_pe() -> bytes:
    """A PE file with no import tables, as test_msi_paths.py defines it: the
    build runs check_msi.py imports on the staged client, and that check must
    pass for the script to reach the download step the test stops at."""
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
@pytest.mark.parametrize("original", [None, "-C debuginfo=2"])
@pytest.mark.parametrize("outcome", ["success", "failure", "throw"])
def test_msi_restores_rustflags(tmp_path, original, outcome):
    script = tmp_path / SCRIPT
    script.parent.mkdir(parents=True)
    repo = Path(__file__).resolve().parents[1]
    shutil.copyfile(repo / SCRIPT, script)
    # The build's import check runs check_msi.py from the checkout it sits in.
    checker = tmp_path / "scripts/ci/check_msi.py"
    checker.parent.mkdir(parents=True)
    shutil.copyfile(repo / "scripts/ci/check_msi.py", checker)
    pe = minimal_pe()
    client = tmp_path / "clients/target/release/freefall-windows.exe"
    pet = tmp_path / "clients/target/release/freefall-pet.exe"
    client.parent.mkdir(parents=True)
    client.write_bytes(pe)
    pet.write_bytes(pe)
    env = dict(os.environ, CARGO_OUTCOME=outcome)
    if original is None:
        env.pop("RUSTFLAGS", None)
    else:
        env["RUSTFLAGS"] = original

    command = r"""
    $ErrorActionPreference = 'Stop'
    $before = $env:RUSTFLAGS
    function cargo {
        $global:observed = $env:RUSTFLAGS
        if ($env:CARGO_OUTCOME -eq 'throw') { throw 'cannot start cargo' }
        $global:LASTEXITCODE = if ($env:CARGO_OUTCOME -eq 'failure') { 1 } else { 0 }
        $exe = Join-Path (Get-Location) 'clients\target\release\freefall-windows.exe'
        @{ reason = 'compiler-artifact'; target = @{ name = 'freefall-windows' }; executable = $exe } |
            ConvertTo-Json -Compress
    }
    function Invoke-WebRequest { throw 'stopped before download' }
    $expected = @{ success = 'stopped before download'; failure = 'cargo build failed'; throw = 'cannot start cargo' }
    try {
        & .\clients\windows\packaging\build-msi.ps1 -PythonUrl offline -PythonSha256 ('0' * 64)
    } catch {
        if ($_.Exception.Message -ne $expected[$env:CARGO_OUTCOME]) { throw }
        if ($observed -notlike '*--remap-path-prefix=*=freefall*--remap-path-prefix=*=cargo*') {
            throw 'missing remapping flags'
        }
        if ($before -cne $env:RUSTFLAGS) { throw 'RUSTFLAGS changed' }
        exit 0
    }
    exit 1
    """
    subprocess.run(
        [shutil.which("pwsh") or "powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
        cwd=tmp_path,
        env=env,
        timeout=30,
        check=True,
    )
