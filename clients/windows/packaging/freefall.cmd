@echo off
chcp 65001 >nul
rem On Chinese Windows (console code page 936), cmd.exe's batch parser loses
rem sync with this UTF-8 file when the code page changes mid-run, and chops
rem the Chinese lines below into fragments it tries to run. Restart once so
rem the inner process starts with the console already on 65001 and parses
rem this whole file as UTF-8 from the first byte.
if "%~1"=="--_utf8" goto _main
set "ERRORLEVEL="
pushd "%~dp0"
%ComSpec% /d /c freefall.cmd --_utf8
set "FF_RC=%errorlevel%"
popd
exit /b %FF_RC%
:_main
rem Freefall (the Start menu entry): start the bundled brain in its own window
rem unless one already answers, then ask for tasks and run each one with the
rem Windows client in its default mode, dry-run: nothing is clicked or typed.
rem No program of its own: cmd.exe runs this, and the brain runs through
rem freefall-brain.cmd (python.exe -I -B).
setlocal EnableExtensions DisableDelayedExpansion
title Freefall
set "HERE=%~dp0"
set "CLIENT=%HERE%bin\freefall-windows.exe"

echo Windows 预览版：Freefall 会规划每个任务并展示它将要做什么。
echo 它暂不会点击或输入。
echo.

rem Is a brain answering? --fake: fake backends, so the check installs no
rem input hooks and captures nothing from the screen; without --text it only
rem connects, and exits 0 when the brain answers and 1 when none does. Any
rem other code (2, 4 and up, or negative when Windows cannot load or stops the
rem client) means the client itself failed: stop and say so, never "ready".
rem An ERRORLEVEL variable in the environment would hide the real code.
set "ERRORLEVEL="
rem The owner token of the brain this launcher starts (below). One left in
rem the environment from elsewhere would make the client refuse every brain.
set "FREEFALL_OWNER_TOKEN="
set "FREEFALL_OWNER_BRAIN="
if not exist "%CLIENT%" goto no_client
"%CLIENT%" --fake >nul 2>&1
set "CODE=%errorlevel%"
if "%CODE%"=="0" goto ready
rem 3: another Freefall's brain answers and serves only the Freefall that
rem started it. A second brain could not get the port: say so instead.
if "%CODE%"=="3" goto other_freefall
if not "%CODE%"=="1" goto client_failed
rem No brain answers: start one, but only when its files are there. A brain
rem that already answers needs none of them.
set "MISSING=%HERE%freefall-brain.cmd"
if not exist "%MISSING%" goto missing
set "MISSING=%HERE%brain\python\python.exe"
if not exist "%MISSING%" goto missing
rem A fresh 32-byte owner token for the brain started here. The brain reads
rem it once (FREEFALL_OWNER_TOKEN) and every client run below proves it holds
rem the same token and checks the brain's answer before anything is sent, so
rem a program that only holds the port gets nothing (same handshake as the
rem Mac app). The check below waits for that proof, not for any reply.
for /f "delims=" %%t in ('call "%MISSING%" -I -B -c "import secrets; print(secrets.token_hex(32))"') do set "FREEFALL_OWNER_TOKEN=%%t"
if not defined FREEFALL_OWNER_TOKEN goto no_token
set "FREEFALL_OWNER_BRAIN=ws://127.0.0.1:8765/v1/session"
echo 正在单独的窗口中启动 Freefall 大脑……
rem --only-named-hosted: a key in the environment alone never picks a hosted
rem safety checker or speech-to-text (as the client's own brain start).
start "Freefall brain" /min "%HERE%freefall-brain.cmd" --only-named-hosted
for /l %%i in (1,1,60) do (
  timeout /t 1 /nobreak >nul
  "%CLIENT%" --fake >nul 2>&1 && goto ready
)
echo 大脑在一分钟内没有响应。请打开任务栏上的 "Freefall brain"
echo 窗口查看原因。
pause
exit /b 1

:other_freefall
echo Freefall 已在运行：它的大脑只服务启动它的那个 Freefall。请关闭任务栏上的
echo "Freefall brain" 窗口（以及另一个 Freefall 窗口），然后重新启动 Freefall。
goto stop

:no_token
echo Freefall 无法启动它的大脑：内置 Python 没有生成 owner token：
echo   "%MISSING%"
echo 请重新安装 Freefall 以恢复它。
goto stop

:no_client
echo Freefall 无法启动：Windows 客户端缺失：
echo   "%CLIENT%"
echo 请重新安装 Freefall 以恢复它。
goto stop

:client_failed
echo Freefall 无法启动：Windows 客户端以代码 %CODE% 退出：
echo   "%CLIENT%"
echo 请在终端中运行该文件以查看错误，或重新安装 Freefall。
goto stop

:missing
echo Freefall 无法启动它的大脑：此文件缺失：
echo   "%MISSING%"
echo 请重新安装 Freefall 以恢复它。
goto stop

:stop
pause
exit /b 1

:ready
echo Freefall 已就绪。连按两次 Esc 可停止任务。
echo 大脑会在单独的窗口中持续运行；关闭该窗口即可停止它。
echo.

:ask
set "TASK="
set /p "TASK=Freefall 要做什么？ "
if not defined TASK goto ask
rem Delayed expansion keeps & | < > ^ in the task as text; quotes are dropped
rem so the task stays one argument.
setlocal EnableDelayedExpansion
set "TASK=!TASK:"=!"
"!CLIENT!" --text "!TASK!"
endlocal
echo.
goto ask
