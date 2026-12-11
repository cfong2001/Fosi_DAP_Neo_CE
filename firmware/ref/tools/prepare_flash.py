#!/usr/bin/env python3
"""Offline package review and matched-date recovery preparation; no device I/O.

The candidate is the image the Rust build writes, firmware/out/neo.img, and
it must match the hash pinned in firmware/PINS.txt. The tool reads its inputs
and writes only new files inside the output directory. It opens no device, no
internal storage and no SD card. Writing the internal firmware area stays with
the documented Rockusb or stock updater route, and CE itself writes only
/NEOCE.CFG and /NEOCE.IDX on the card.
"""
import argparse
import datetime as dt
import hashlib
import json
from pathlib import Path
import struct
from rknano_image import Image,rk_crc32
from firmware_patch import bcd_date
ROOT=Path(__file__).resolve().parents[1]
FIRMWARE=ROOT.parent
PINS=FIRMWARE/'PINS.txt'
BUILT=FIRMWARE/'out'/'neo.img'
TEMPLATE=ROOT/'DP3_V137.img'
from official_images import OFFICIAL as _OFFICIAL_IMAGES
OFFICIAL={sha:version for sha,(version,_date) in _OFFICIAL_IMAGES.items()}

def digest(raw):return hashlib.sha256(raw).hexdigest()
def image_date(raw):
    year,day=struct.unpack_from('<HH',raw)
    s=f'{year:04x}{day:04x}'
    if not s.isdigit():raise ValueError('header date has non-BCD digits')
    return dt.datetime.strptime(s,'%Y%m%d').date()
def audit(raw):
    im=Image(raw);mirror=im.u32(0x1f4)
    if len(im.modules)!=82:raise ValueError('module count must be 82')
    if mirror%512 or mirror+512>len(raw)-4:raise ValueError('invalid aligned header mirror')
    if raw[:512]!=raw[mirror:mirror+512]:raise ValueError('header mirror mismatch')
    if im.u32(len(raw)-4)!=rk_crc32(raw[:-4]):raise ValueError('trailer CRC mismatch')
    transfer=(mirror+0x104000)&~0xfffff
    if transfer!=0xd00000:raise ValueError('rounded updater transfer differs from stock 13 MiB')
    ranges=[]
    for m in im.modules:
        for kind in ('code','data'):
            off,n=im.module_region(m['index'],kind)
            if n and (off<0x400 or off+n>mirror):raise ValueError(f'module {m["index"]} {kind} outside payload')
            if n:ranges.append((off,off+n,m['index'],kind))
    # Overlay execution spans deliberately overlap; stored payload ranges must not.
    for a,b in zip(sorted(ranges),sorted(ranges)[1:]):
        if a[1]>b[0]:raise ValueError(f'stored module segments overlap: {a[2:]} / {b[2:]}')
    for name,s in im.sections.items():
        if s['offset']<0x400 or s['offset']+s['length']>mirror:raise ValueError(f'{name} outside payload')
    if mirror+512>transfer:raise ValueError('mirror lies outside updater transfer')
    if any(raw[transfer:-4]):raise ValueError('nonzero payload would be omitted by the updater transfer')
    return {'sha256':digest(raw),'bytes':len(raw),'header_date':image_date(raw).isoformat(),
            'mirror_offset':hex(mirror),'updater_transfer_bytes':transfer,
            'nonzero_payload_after_transfer':False,'stored_segments':len(ranges),
            'package_checks':'passed','hardware_boot_verified':False,
            'physical_slot_geometry_verified':False,'recovery_on_device_verified':False}
def redated(raw,date):
    audit(raw)
    date_string=date.strftime('%Y%m%d')
    out=bytearray(raw);mirror=struct.unpack_from('<I',raw,0x1f4)[0]
    out[:4]=bcd_date(date_string);out[mirror:mirror+512]=out[:512]
    struct.pack_into('<I',out,len(out)-4,rk_crc32(out[:-4]))
    result=bytes(out);audit(result)
    # Only the two date fields and outer CRC may differ.
    spans=((0,4),(mirror,mirror+4),(len(out)-4,len(out)))
    if any(a!=b and not any(lo<=i<hi for lo,hi in spans) for i,(a,b) in enumerate(zip(raw,result))):
        raise ValueError('redating changed bytes outside the date fields and CRC')
    return result

def release_pins():
    pins={}
    for line in PINS.read_text().splitlines():
        if line.startswith('#') or not line.strip():continue
        name,h=line.split()[:2];pins[h]=name
    return pins

def gate_report(raw):
    """Run the flash gate (tools/flash_gate.py) on a prepared candidate."""
    import sys
    sys.path.insert(0,str(FIRMWARE/'tools'))
    import flash_gate
    return flash_gate.gate(raw,TEMPLATE.read_bytes())

def prepare(candidate,official,date=None):
    if digest(candidate) not in release_pins():raise ValueError('candidate is not the build pinned in firmware/PINS.txt')
    if digest(official) not in OFFICIAL:raise ValueError('official recovery source is not a verified DP3 image (' + '/'.join(sorted(OFFICIAL.values())) + ')')
    c=audit(candidate);o=audit(official)
    latest=max(image_date(candidate),image_date(official))
    build=date or latest+dt.timedelta(days=1)
    if build<=latest:raise ValueError('candidate date must be newer than both input images')
    recovery_date=build+dt.timedelta(days=1)
    ce=redated(candidate,build);recovery=redated(official,recovery_date)
    gate=gate_report(ce)
    report={'status':'OFFLINE CHECKS PASSED; DEVICE QUALIFICATION REQUIRED',
            'source_candidate':c,'source_official':{**o,'version':OFFICIAL[digest(official)]},
            'prepared_candidate':audit(ce),'prepared_recovery':audit(recovery),
            'source_candidate_not_newer_than_official':image_date(candidate)<=image_date(official),
            'flash_gate':{'prepared_candidate':'passed','module0':gate['module0']},
            'modified_code_or_resources':False,
            'official_source_matches_device_verified':False,
            'full_device_backup_verified':False,
            'release_gate':'Do not flash until a full device backup, readback-verified slot map, recovery entry and restore procedure are established on this unit.',
            'recovery_note':'Recovery is the supplied official firmware with a newer header date; no CE code is present. Date ordering is a traced validator rule, not proof of early-boot acceptance.'}
    return ce,recovery,report

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--candidate',type=Path,default=BUILT)
    p.add_argument('--official',type=Path,required=True,help='verified official image matching the firmware/model currently on the device')
    p.add_argument('--date',help='YYYYMMDD, strictly newer than both inputs; otherwise next day after the newer input')
    p.add_argument('--output',type=Path,required=True,help='new directory; existing paths are refused')
    a=p.parse_args()
    if a.output.exists() or a.output.is_symlink():p.error('output already exists')
    date=dt.datetime.strptime(a.date,'%Y%m%d').date() if a.date else None
    ce,recovery,report=prepare(a.candidate.read_bytes(),a.official.read_bytes(),date)
    a.output.mkdir(parents=True,exist_ok=False)
    for name,raw in (('DP3_CE_candidate.img',ce),('DP3_official_recovery.img',recovery)):
        with (a.output/name).open('xb') as f:f.write(raw)
    with (a.output/'REVIEW.json').open('x') as f:json.dump(report,f,indent=2);f.write('\n')
    with (a.output/'SHA256SUMS').open('x') as f:
        f.write(f'{digest(ce)}  DP3_CE_candidate.img\n{digest(recovery)}  DP3_official_recovery.img\n')
    print(json.dumps(report,indent=2))
if __name__=='__main__':main()
