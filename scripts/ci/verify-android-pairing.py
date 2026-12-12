#!/usr/bin/env python3
"""Check the packaged DEX names used by pairing, JNI and Protobuf Lite.

Debug unit tests do not run R8. Check the minified release APK itself so a
missing SDK consumer rule cannot silently break fresh-install enrollment.
"""

import argparse
import struct
import sys
import zipfile


def dex_symbols(dex):
    if not dex.startswith(b"dex\n"):
        raise ValueError("unsupported DEX format")
    string_count, string_offset = struct.unpack_from("<II", dex, 56)
    strings = []
    for index in range(string_count):
        offset = struct.unpack_from("<I", dex, string_offset + index * 4)[0]
        # Skip the ULEB128 UTF-16 length; descriptors below contain only ASCII.
        while dex[offset] & 0x80:
            offset += 1
        offset += 1
        strings.append(dex[offset:dex.index(b"\0", offset)].decode("utf-8", errors="replace"))
    type_count, type_offset = struct.unpack_from("<II", dex, 64)
    types = [strings[struct.unpack_from("<I", dex, type_offset + index * 4)[0]]
             for index in range(type_count)]
    class_count, class_offset = struct.unpack_from("<II", dex, 96)
    classes = {types[struct.unpack_from("<I", dex, class_offset + index * 32)[0]]
               for index in range(class_count)}
    # Protobuf Lite's schema strings survive obfuscation even if the actual
    # fields do not. Inspect field_ids (owner, type, name), not string matches.
    field_count, field_offset = struct.unpack_from("<II", dex, 80)
    fields = set()
    for index in range(field_count):
        owner, _, name = struct.unpack_from("<HHI", dex, field_offset + index * 8)
        if strings[name].endswith("_"):
            fields.add((types[owner], strings[name]))
    return classes, fields


def verify_schemas(mapping, fields):
    # Class names may change. The runtime still looks up these fields by name.
    required = {
        "ProtocolVersion": ("major_", "minor_"),
        "SessionHello": ("protocolVersion_", "nodeId_", "endpoints_"),
        "StreamHeader": ("capabilitySessionId_", "payloadTypeUrl_"),
        "capabilities.screen.ScreenStart": ("maxFps_", "targetBitrateKbps_"),
    }
    prefix = "org.anchor.sdk.v2."
    renamed = {}
    with open(mapping, encoding="utf-8") as lines:
        for line in lines:
            if line.startswith(prefix) and line.rstrip().endswith(":"):
                before, after = line.strip()[:-1].split(" -> ", 1)
                renamed[before[len(prefix):]] = after
    for message, names in required.items():
        owner = "L" + renamed.get(message, prefix + message).replace(".", "/") + ";"
        for name in names:
            if (owner, name) not in fields:
                sys.exit(f"R8 removed or renamed {prefix}{message}.{name}; check the SDK consumer rules")
    print("Protocol v2 handshake, stream and screen schema field names verified")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk")
    parser.add_argument("--mapping", help="R8 mapping.txt from the same build; enables v2 schema checks")
    args = parser.parse_args()
    apk = args.apk
    classes = set()
    fields = set()
    with zipfile.ZipFile(apk) as archive:
        for name in archive.namelist():
            if name.startswith("classes") and name.endswith(".dex"):
                dex_classes, dex_fields = dex_symbols(archive.read(name))
                classes.update(dex_classes)
                fields.update(dex_fields)
    required = {
        "org.bouncycastle.jcajce.provider.asymmetric.EC$Mappings",
        "org.bouncycastle.jcajce.provider.asymmetric.ec.KeyPairGeneratorSpi$EC",
        "org.bouncycastle.jcajce.provider.asymmetric.ec.SignatureSpi$ecDSA256",
        "org.bouncycastle.jcajce.provider.asymmetric.X509$Mappings",
        "org.bouncycastle.jcajce.provider.asymmetric.x509.CertificateFactory",
        "org.anchor.sdk.MsQuicRuntime",
        "org.anchor.sdk.MsQuicTransport",
        "org.anchor.sdk.MsQuicListener$NativeAccepted",
        "org.anchor.sdk.QuicEvent$Connected",
        "org.anchor.sdk.QuicEvent$Closed",
        "org.anchor.sdk.QuicEvent$Failed",
        "org.anchor.sdk.QuicEvent$Datagram",
        "org.anchor.sdk.QuicEvent$StreamData",
    }
    missing = sorted(name for name in required if "L" + name.replace(".", "/") + ";" not in classes)
    if missing:
        sys.exit("Pairing or native transport classes missing or renamed in " + apk + ":\n  "
                 + "\n  ".join(missing) + "\nCheck anchorSdk's consumer ProGuard rules.")
    print(f"Pairing and native transport classes verified in {apk}")
    if args.mapping:
        verify_schemas(args.mapping, fields)


if __name__ == "__main__":
    main()
