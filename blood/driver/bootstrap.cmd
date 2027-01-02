@echo off
setlocal
rem cmd /c only executes the first line of a multi-line genrule. Stage the
rem release locally and give the seed absolute paths before changing drives.
set "work=%TEMP%\fh-%RANDOM%-%RANDOM%"
set "BLOOD_CC=%~f2"
set "out=%~f3"
set "LIB=%~f4;%~f5;%~f7\ucrt\x64;%~f7\um\x64"
set "INCLUDE=%~f6;%~f7\ucrt;%~f7\shared;%~f7\um"
set "BLOOD_WIN_DIRECT_LLD=off"
set "BLOOD_JOBS=4"
set "BLOOD_OFFLINE=1"
set "BLOOD_DAEMON=0"
set "BLOOD_CACHE_DIR=%work%\cache"
mkdir "%work%\src" || exit /b 1
"%SystemRoot%\System32\tar.exe" -xf "%~f1" -C "%work%" || goto fail
copy /Y blood\driver\*.blood "%work%\src\" || goto fail
pushd "%work%\src" || goto fail
"%work%\bin\blood.exe" build --dev driver.main -o "%out%"
set rc=%errorlevel%
popd
rmdir /s /q "%work%"
exit /b %rc%
:fail
rmdir /s /q "%work%"
exit /b 1
