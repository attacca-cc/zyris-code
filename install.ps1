<#
Install zyris-code on Windows.

    irm https://github.com/attacca-cc/zyris-code/releases/latest/download/install.ps1 | iex

To pass options, download it first:

    irm https://github.com/attacca-cc/zyris-code/releases/latest/download/install.ps1 -OutFile install.ps1
    .\install.ps1 -Version v0.1.0

**Nothing here needs administrator rights.** It installs under your own profile and edits only
your own PATH.
#>
[CmdletBinding()]
param(
    # Install this release instead of the newest.
    [string] $Version,
    # Install here instead of %LOCALAPPDATA%\Programs\zyris-code.
    [string] $Dir = $(if ($env:ZYRIS_CODE_INSTALL_DIR) { $env:ZYRIS_CODE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\zyris-code' }),
    # Leave PATH alone.
    [switch] $NoModifyPath
)

$ErrorActionPreference = 'Stop'
# Expand-Archive and Invoke-WebRequest otherwise draw a progress banner over the top of the console,
# on top of the rows below, and in Windows PowerShell it slows them down several times over.
$ProgressPreference = 'SilentlyContinue'

# A self-update hands us the install directory it read with Rust's canonicalize, which on Windows
# is the extended-length form (\\?\C:\...). PowerShell's path cmdlets cannot parse that prefix:
# Join-Path fails with "the value of argument 'drive' is null" and the install dies at exit 1
# before the binary is placed, so the update never takes and every launch tries again. Bring it
# back to an ordinary path. Written to tolerate old binaries too — they fetch this script fresh.
if ($Dir) {
    if ($Dir.StartsWith('\\?\UNC\')) { $Dir = '\\' + $Dir.Substring('\\?\UNC\'.Length) }
    elseif ($Dir.StartsWith('\\?\')) { $Dir = $Dir.Substring('\\?\'.Length) }
}

# Without this, older PowerShell hosts negotiate a TLS version GitHub no longer accepts and the
# download fails with something that reads like a network fault.
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo  = 'attacca-cc/zyris-code'
$Bin   = 'zyris-code'
# **`zyris` is not ours.** This installer used to place a second copy under that name. The command
# that installs a Zyris node is `zyris`, so whichever of the two landed second silently won. The
# name is left alone here, and a copy an earlier version placed is removed below. Kept the same as
# the shell installer on purpose: a short name that exists on one platform and not the other is
# worse than one that exists on neither.
$StaleAlias = 'zyris'

# ── How it looks ─────────────────────────────────────────────────────────────
#
# **One account in marked rows**, with the marks and colours install.sh and the app use, so an
# update reads as one thing. **ASCII marks**: half the fonts a Windows console ships with draw a
# check mark as a box. `Write-Host -ForegroundColor` rather than escapes, because it colours on
# every console, including one where VT processing is off.
$Paint = -not $env:NO_COLOR

function Write-Painted([string] $Text, [ConsoleColor] $Color, [switch] $NoNewline) {
    if ($Paint) { Write-Host $Text -ForegroundColor $Color -NoNewline:$NoNewline }
    else { Write-Host $Text -NoNewline:$NoNewline }
}

function Write-Row([string] $Mark, [ConsoleColor] $Color, [string] $Label, [string] $Detail) {
    Write-Host '  ' -NoNewline
    Write-Painted $Mark $Color -NoNewline
    Write-Painted (' {0,-10} ' -f $Label) White -NoNewline
    Write-Host $Detail
}

# A line under a row: an explanation dim, a command to type bright.
function Write-Hint([string] $Text) { Write-Painted "    $Text" DarkGray }
function Write-Command([string] $Text) { Write-Painted "      $Text" White }

# **A clean line, not an error record.** The record PowerShell prints for a `throw` is five lines of
# CategoryInfo around one sentence. Run with -File, exit 1 is what the app reads as a failed
# update. Under `irm | iex` there is no script to leave, and `exit` would close the window somebody
# typed into, so the error is thrown on instead.
function Stop-Install([string] $Message) {
    Write-Row 'x' Red 'error' $Message
    if ($PSCommandPath) { exit 1 }
    throw $Message
}

# ── Which build ──────────────────────────────────────────────────────────────
$arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'x86_64' }
    'ARM64' { 'aarch64' }
    default { $null }
}
if (-not $arch) {
    Stop-Install "unsupported architecture: $env:PROCESSOR_ARCHITECTURE"
}
$target  = "$arch-pc-windows-msvc"
$archive = "$Bin-$target.zip"

$base = if ($Version) {
    "https://github.com/$Repo/releases/download/$Version"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

# ── Fetch ────────────────────────────────────────────────────────────────────
#
# **The archive is fetched by hand so it can say how far along it is.** `Invoke-WebRequest` has a
# progress display of its own, but in Windows PowerShell it is a full-width banner drawn over the
# top of the console and it costs more time than it explains — measurably several times the
# download itself, because the bar is redrawn per read. Reading the stream here means one line,
# rewritten in place, and no such cost.
#
# Everything smaller stays on `Invoke-WebRequest`: a bar for a one-line checksum file is noise.
function Get-Archive {
    param([string] $Url, [string] $Path)

    # **Only drawn for somebody watching.** Redirected to a file or a build log, `\r` does not
    # return anywhere and every update becomes another line.
    $watching = -not [Console]::IsOutputRedirected

    $response = ([Net.WebRequest]::Create($Url)).GetResponse()
    $total = $response.ContentLength
    $in = $response.GetResponseStream()
    $out = [IO.File]::Create($Path)
    try {
        $buffer = New-Object byte[] 131072
        $done = 0
        $shown = -1
        while (($read = $in.Read($buffer, 0, $buffer.Length)) -gt 0) {
            $out.Write($buffer, 0, $read)
            $done += $read
            # Redrawn when the number changes, not per read: at 128 KiB a chunk that is hundreds
            # of writes for the same picture.
            if ($watching -and $total -gt 0) {
                $percent = [int](100 * $done / $total)
                if ($percent -ne $shown) {
                    $shown = $percent
                    $filled = [int](28 * $percent / 100)
                    # `#` and `.`, because a block-drawing character is a box in half the fonts a
                    # Windows console ships with.
                    $size = '{0,5:N1} / {1:N1} MB' -f ($done / 1MB), ($total / 1MB)
                    Write-Host "`r    [" -NoNewline
                    Write-Painted ('#' * $filled) Cyan -NoNewline
                    Write-Painted ('.' * (28 - $filled)) DarkGray -NoNewline
                    Write-Host ("] {0,3}%  {1}" -f $percent, $size) -NoNewline
                }
            }
        }
        if ($shown -ge 0) { Write-Host '' }
    } finally {
        $out.Close()
        $in.Close()
        $response.Close()
    }
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("zyris-code-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp -Force | Out-Null
try {
    Write-Host ''
    Write-Host '  ' -NoNewline
    Write-Painted 'zyris-code' Cyan -NoNewline
    Write-Painted ' installer' White
    Write-Hint ("{0} - {1} - {2}" -f $(if ($Version) { $Version } else { 'latest' }), $target, $Dir)
    Write-Host ''

    Write-Row '>' Cyan 'download' $archive
    try {
        Get-Archive -Url "$base/$archive" -Path (Join-Path $tmp $archive)
    } catch {
        throw "no build for $target in that release. See https://github.com/$Repo/releases"
    }

    # **Check the download before unpacking it.** This is a binary about to go on your PATH.
    $sums = Join-Path $tmp 'SHA256SUMS'
    try {
        Invoke-WebRequest -Uri "$base/SHA256SUMS" -OutFile $sums -UseBasicParsing
    } catch {
        $sums = $null
        Write-Row '!' Yellow 'skipped' 'checksum: SHA256SUMS is missing from this release'
    }
    if ($sums) {
        $want = (Get-Content $sums | Where-Object { $_ -match "\s$([regex]::Escape($archive))$" } |
                 ForEach-Object { ($_ -split '\s+')[0] } | Select-Object -First 1)
        if (-not $want) { throw "$archive is not listed in SHA256SUMS" }
        $got = (Get-FileHash -Path (Join-Path $tmp $archive) -Algorithm SHA256).Hash
        if ($got -ne $want.ToUpperInvariant()) {
            throw "checksum mismatch for $archive - refusing to install"
        }
        Write-Row '+' Green 'verified' 'sha256 checksum'
    }

    # ── Install ──────────────────────────────────────────────────────────────
    Expand-Archive -Path (Join-Path $tmp $archive) -DestinationPath $tmp -Force
    $exe = Join-Path $tmp "$Bin.exe"
    if (-not (Test-Path $exe)) { throw "the archive did not contain $Bin.exe" }

    New-Item -ItemType Directory -Path $Dir -Force | Out-Null

    # **A running .exe cannot be overwritten on Windows, but it can be renamed.** The handle
    # follows the file, so moving it aside frees the name at once and the process that is using
    # it carries on undisturbed. Overwriting in place is what fails with "the process cannot
    # access the file" - which reads like a permissions problem and is not one.
    #
    # This is what lets zyris-code update itself. Without it a self-update could only ever tell
    # you to close the thing you were using.
    #
    # **The name moved aside has to be one nothing is using.** A fixed `.exe.old` is only free the
    # first time. Update once while a copy is running, and that copy goes on executing the file now
    # called `.exe.old`; update again and it can neither be deleted nor renamed onto, so the new
    # binary has nowhere to go and Copy-Item fails with "the process cannot access the file" -- on
    # the name it was never asked to touch. That is exactly the report this handles: the first
    # update worked, the second one, from a window still running the first version, did not.
    function Install-Binary($From, $To) {
        if (Test-Path $To) {
            # Everything earlier updates left behind, now that nothing is holding it. Whatever is
            # still running keeps its file and is skipped.
            $dir = Split-Path $To
            $leaf = Split-Path $To -Leaf
            Get-ChildItem -Path $dir -Filter "$leaf.old*" -File -ErrorAction SilentlyContinue |
                ForEach-Object { Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue }

            # A free name. `.old` for the ordinary case, `.old2` and on while older copies are
            # still executing the ones before it.
            $aside = "$To.old"
            $n = 2
            while ((Test-Path $aside) -and ($n -lt 100)) {
                $aside = "$To.old$n"
                $n++
            }
            try {
                Move-Item $To $aside -Force
            } catch {
                # Renaming failed for some other reason; overwriting may still work.
            }
        }
        Copy-Item $From $To -Force
    }

    Install-Binary $exe (Join-Path $Dir "$Bin.exe")

    # Take back the `zyris` name if an earlier version of this script left it here. Windows has no
    # usable symlink without elevation, so what it left is a *copy* — remove it only when it is
    # byte-identical to a build of ours, which is the only evidence available that we put it there.
    $stale = Join-Path $Dir "$StaleAlias.exe"
    if (Test-Path $stale) {
        $sameAsNew = (Get-FileHash $stale).Hash -eq (Get-FileHash $exe).Hash
        $sameAsOld = $false
        try {
            $sameAsOld = (Get-Item $stale).VersionInfo.ProductName -eq $Bin
        } catch { }
        if ($sameAsNew -or $sameAsOld) {
            Remove-Item $stale -Force -ErrorAction SilentlyContinue
            Write-Row '+' Green 'removed' "the old $StaleAlias.exe; the command is $Bin"
        } else {
            Write-Row '!' Yellow 'note' "$stale was not placed by this installer and was left alone"
        }
    }

    Write-Row '+' Green 'installed' (Join-Path $Dir "$Bin.exe")

    # ── PATH ─────────────────────────────────────────────────────────────────
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $onPath = ($userPath -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ieq $Dir.TrimEnd('\')) })

    if ($NoModifyPath) {
        # **An update passes this**, and somebody already running it needs no telling how to start
        # it -- only, if it is so, that the directory is not where their shell looks.
        if (-not $onPath) {
            Write-Row '!' Yellow 'not found' "$Dir is not on your PATH. Add it yourself:"
            Write-Command "[Environment]::SetEnvironmentVariable('Path', `"$Dir;`$env:Path`", 'User')"
        }
    } elseif ($onPath) {
        Write-Host ''
        Write-Host '  ' -NoNewline
        Write-Painted 'Run it with  ' DarkGray -NoNewline
        Write-Painted $Bin White
        Write-Host ''
    } else {
        # **User scope, not machine.** Machine scope needs elevation and would change PATH for
        # everyone on the box for the sake of one account's tool.
        $updated = if ([string]::IsNullOrEmpty($userPath)) { $Dir } else { "$userPath;$Dir" }
        [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
        # The line above only reaches processes started afterwards, so this session gets it too —
        # otherwise `zyris-code` fails right after an install that said it succeeded.
        $env:Path = "$env:Path;$Dir"
        Write-Row '+' Green 'PATH' "added $Dir"
        Write-Hint 'open a new terminal to pick it up everywhere'
        Write-Host ''
        Write-Host '  ' -NoNewline
        Write-Painted 'Run it with  ' DarkGray -NoNewline
        Write-Painted $Bin White
        Write-Host ''
    }
} catch {
    Stop-Install $_.Exception.Message
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
