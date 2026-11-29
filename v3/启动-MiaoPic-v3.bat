@echo off
setlocal
set "PATH=C:\Qt\6.8.3\msvc2022_64\bin;%PATH%"
start "" "%~dp0build\windows-msvc\apps\desktop-qt\MiaoPic.exe" %*
