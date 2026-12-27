"""ABI constants read from include/ce_core1_abi.h, the only source of truth.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import re
from pathlib import Path

HEADER = Path(__file__).resolve().parent.parent / "include" / "ce_core1_abi.h"
_DEFINE = re.compile(r"^#define\s+(CE_\w+)\s+(0x[0-9A-Fa-f]+|\d+)\b", re.M)

ABI = {name: int(value, 0) for name, value in _DEFINE.findall(HEADER.read_text())}

STATUS_NAMES = {ABI[name]: name.removeprefix("CE_").removeprefix("ERR_") for name in (
    "CE_OK", "CE_END", "CE_ERR_UNSUPPORTED", "CE_ERR_FORMAT", "CE_ERR_IO", "CE_ERR_STATE",
    "CE_ERR_RANGE", "CE_ERR_COMMAND", "CE_ERR_INTERNAL")}
