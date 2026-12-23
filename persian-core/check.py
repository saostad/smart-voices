"""Exercise the real C ABI silently on the host. No playback or saved audio."""
import argparse
import ctypes as c
from pathlib import Path
import math
import os

root = Path(__file__).resolve().parents[1]
callback = c.CFUNCTYPE(c.c_int, c.POINTER(c.c_float), c.c_int)
pointer = c.c_void_p
text = c.c_char_p


def check(lib, family, model):
    voice = pointer()
    rate = lib.dorna_open(str(model).encode(), family, b'{}', c.byref(voice))
    assert rate == 24000 and voice.value, f'Could not open family {family}, status {rate}'
    try:
        raw = (root / 'assets/persian/speech.json').read_bytes()
        phrase = 'اینجا رادیو دُرنا است. هلو را دوست دارم.'.encode()
        audio = []
        @callback
        def receive(pcm, length):
            if pcm:
                audio.extend(pcm[:length])
            return 0

        def speak(profile, prepare=0, cb=receive):
            return lib.dorna_speak(voice, phrase, profile, 1., prepare, cb)
        assert speak(b'{}') == -8 and not audio
        assert speak(raw, cb=callback(lambda *_: 1)) == 1 and not audio
        assert speak(raw, prepare=1) == 0 and not audio
        assert speak(raw) == 0 and len(audio) > rate // 2
        assert all(map(math.isfinite, audio)) and max(map(abs, audio)) > 0.01
        print(f'Family {family}: {len(audio) / rate:.2f} seconds of valid PCM at {rate} Hz')
    finally:
        assert lib.dorna_close(voice) == 0


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('library', type=Path)
    parser.add_argument('--pocket', type=Path)
    parser.add_argument('--ava', type=Path)
    parser.add_argument('--pokka', type=Path)
    args = parser.parse_args()
    if not (args.pocket or args.ava or args.pokka):
        parser.error('Supply a Pocket, Tiny Ava or Pokka model')
    lib = c.CDLL(str(args.library.resolve()))
    lib.dorna_open.argtypes = [text,c.c_int,text,c.POINTER(pointer)]
    lib.dorna_speak.argtypes = [pointer,text,text,c.c_float,c.c_int,callback]
    lib.dorna_close.argtypes = [pointer]
    assert lib.dorna_abi() == 1
    lib.dorna_revision.restype = text
    assert lib.dorna_revision().decode() == os.environ['DORNA_CORE_ID']
    for family, model in enumerate([args.pocket,args.ava,args.pokka], 1):
        if model:
            check(lib, family, model)
