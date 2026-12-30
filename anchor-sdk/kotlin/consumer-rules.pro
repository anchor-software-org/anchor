# BouncyCastleProvider discovers algorithm mappings and implementations by
# class name. SdkIdentityStore needs EC key generation/signing and X.509
# conversion even when the consuming app is minified (including F-Droid).
-keep class org.bouncycastle.jcajce.provider.asymmetric.EC$Mappings { *; }
-keep class org.bouncycastle.jcajce.provider.asymmetric.ec.** { *; }
-keep class org.bouncycastle.jcajce.provider.asymmetric.X509$Mappings { *; }
-keep class org.bouncycastle.jcajce.provider.asymmetric.x509.** { *; }
-keep class org.anchor.sdk.MsQuicListener$NativeAccepted { *; }
# Only native code calls these.
-keepclassmembers class org.anchor.sdk.MsQuicTransport, org.anchor.sdk.MsQuicListener {
    void onNativeEvents();
    void onSendRoom();
}

# Protobuf Lite resolves fields by name when it builds a message schema.
# Cover all Anchor protocol versions, including nested capability packages.
-keepclassmembers class org.anchor.sdk.** extends com.google.protobuf.GeneratedMessageLite {
    <fields>;
}
