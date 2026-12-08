@echo off
rem Runs release.sh from cmd or PowerShell on Windows, in this window, with
rem Git for Windows' bash (cmd would open the .sh file in a new window that
rem closes at the end, and "bash" may be WSL's). Same arguments as
rem release.sh; see docs/RELEASING.md.
setlocal
set "GIT="
for /f "delims=" %%G in ('where git 2^>nul') do if not defined GIT set "GIT=%%G"
if not defined GIT (
    echo release: Git for Windows is needed: https://git-scm.com/download/win
    exit /b 1
)
rem git.exe is in Git\cmd or Git\mingw64\bin; bash.exe in Git\bin.
for %%G in ("%GIT%") do set "GITBIN=%%~dpG"
set "BASH=%GITBIN%..\bin\bash.exe"
if not exist "%BASH%" set "BASH=%GITBIN%..\..\bin\bash.exe"
if not exist "%BASH%" (
    echo release: bash.exe of Git for Windows not found near %GIT%
    exit /b 1
)
"%BASH%" "%~dp0release.sh" %*
exit /b %ERRORLEVEL%
