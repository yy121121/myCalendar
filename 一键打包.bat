@echo off
chcp 65001 >nul
title 我的日历 - 一键打包
cd /d "%~dp0"

echo.
echo ============================================================
echo   我的日历 - 一键打包
echo ============================================================
echo.

REM 查找 Python：优先 conda，其次 PATH 里的 python
set "PY="
if exist "D:\ProgramData\anaconda3\python.exe" set "PY=D:\ProgramData\anaconda3\python.exe"
if not defined PY (
    where python >nul 2>&1 && set "PY=python"
)
if not defined PY (
    echo [错误] 未找到 Python，请先安装 Python 或确认 conda 路径。
    echo.
    pause
    exit /b 1
)

echo 使用 Python: %PY%
echo 正在编译并打包，请稍候（首次约 1 分钟）...
echo.

"%PY%" "myCalendar\deploy\make_release.py" %*
if errorlevel 1 (
    echo.
    echo [打包失败] 请查看上方错误信息。
    echo.
    pause
    exit /b 1
)

echo.
echo [完成] 产物在 myCalendar\release\我的日历_安装包.zip
echo.
start "" explorer "%~dp0myCalendar\release"
pause
