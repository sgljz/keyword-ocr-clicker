#!/usr/bin/env python3
"""windres 的替代预处理器：直接输出 rc 原文（rc 不含任何预处理指令）。"""
import sys

with open(sys.argv[-1], 'r', encoding='utf-8') as f:
    sys.stdout.write(f.read())
