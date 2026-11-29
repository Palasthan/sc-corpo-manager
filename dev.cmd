@echo off
call "%~dp0build-exe.cmd" dev
exit /b %errorlevel%
