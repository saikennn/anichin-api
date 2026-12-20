@echo off
setlocal
set "DEFAULT_PROVIDER=fixture"
set "ANICHIN_BASE_URL=https://anichin.moe/"
set "ALLOWED_HOST=anichin.moe"
set "APP_HOST=127.0.0.1"
set "APP_PORT=3000"
set "REDIS_URL="
echo DonghuaKu fixture - http://127.0.0.1:3000/api/v1/home
echo Tekan Ctrl+C untuk berhenti.
"%~dp0donghuaku.exe"
if errorlevel 1 pause
