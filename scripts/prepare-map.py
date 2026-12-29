"""Generate the offline land mask and coast points from Natural Earth 110m countries.
Usage: python scripts/prepare-map.py ne_110m_admin_0_countries.geojson
"""
from collections import Counter
import json
import math
from pathlib import Path
import struct
import sys

out = Path(__file__).resolve().parents[1] / 'apps/brewer-slint/src'
data = json.loads(Path(sys.argv[1]).read_bytes())
edges = Counter()
mask = bytearray(720 * 360 // 8)
for feature in data['features']:
    geom = feature['geometry']
    polys = geom['coordinates']
    if geom['type'] == 'Polygon':
        polys = [polys]
    for poly in polys:
        scan = [[] for _ in range(360)]
        for ring in poly:
            for a, b in zip(ring, ring[1:]):
                edges[tuple(sorted((tuple(a), tuple(b))))] += 1
                x, y = a
                u, v = b
                if y == v:
                    continue
                for row in range(max(0, int((90-max(y,v))*2)), min(360, int((90-min(y,v))*2)+1)):
                    lat = 90 - (row + 0.5)/2
                    if min(y,v) <= lat < max(y,v):
                        scan[row].append(x + (lat-y)*(u-x)/(v-y))
        for row, xs in enumerate(scan):
            xs.sort()
            for left,right in zip(xs[::2], xs[1::2]):
                for col in range(max(0, math.ceil((left+180)*2-0.5)), min(720, math.ceil((right+180)*2-0.5))):
                    idx = row * 720 + col
                    mask[idx//8] |= 1 << (idx%8)
(out/'world_mask.bin').write_bytes(mask)
with (out/'coast.bin').open('wb') as f:
    for ((x,y),(u,v)), n in sorted(edges.items()):
        if n != 1 or abs(u-x)>180 or abs(x)==abs(u)==180:
            continue
        count = max(1, math.ceil(math.hypot((u-x)*math.cos(math.radians(y)),v-y)*3))
        for i in range(count):
            f.write(struct.pack('<hh', round((y+(v-y)*i/count)*100),round((x+(u-x)*i/count)*100)))
