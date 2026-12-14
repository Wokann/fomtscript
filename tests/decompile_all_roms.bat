@echo off
setlocal
cd /d "%~dp0.."

make
if errorlevel 1 exit /b 1

for %%r in (jp us eu de) do (
    call :export fomt %%r
    if errorlevel 1 exit /b 1
)
for %%r in (jp us) do (
    call :export mfomt %%r
    if errorlevel 1 exit /b 1
)
exit /b 0

:export
echo Decompiling %1_%2...
fomtscript.exe decompile rom\%1_%2.gba --all --script-c --split-text ^
    --library include\%1\%1_callables.h ^
    --constants include\%1\%1_constants.h ^
    --symbols include\%1\%1_scripts_text.sym ^
    --charmap charmap.txt -o decompiled_text\%1_%2
exit /b %errorlevel%
