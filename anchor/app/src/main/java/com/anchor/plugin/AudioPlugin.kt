package com.anchor.plugin

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.util.Log
import com.anchor.AnchorConnectionService
import com.anchor.core.Plugin
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.anchor.sdk.AnchorCapability
import org.anchor.sdk.AnchorDatagramFlow
import org.anchor.sdk.AnchorSession
import org.anchor.sdk.AnchorSessionEvent
import org.anchor.sdk.AudioProtocol
import org.anchor.sdk.VideoFrameProtocol
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt

private const val TAG = "anchor.audio"
private const val DEFAULT_SAMPLE_RATE = 48_000
private const val DEFAULT_FRAME_DURATION_MS = 20

/** Apply gain before either codec and return the absolute peak for the phone meter. */
internal fun amplifyMicPcm(pcm: ByteArray, gain: Float): Int {
    var peak = 0
    for (i in pcm.indices step 2) {
        val sample = (pcm[i].toInt() and 0xff) or (pcm[i + 1].toInt() shl 8)
        val scaled = (sample * gain).roundToInt().coerceIn(-32768, 32767)
        peak = maxOf(peak, abs(scaled))
        pcm[i] = scaled.toByte()
        pcm[i + 1] = (scaled shr 8).toByte()
    }
    return peak
}

/**
 * Bidirectional audio streaming plugin (`org.anchor.audio@1`).
 *
 * - `PHONE_TO_DESKTOP` ("Phone as Microphone"): captures via `AudioRecord` with
 *   optional `AcousticEchoCanceler`, encodes to Opus via `MediaCodec` (falling
 *   back cleanly to PCM S16LE), and streams `KIND_AUDIO` QUIC datagrams.
 * - `DESKTOP_TO_PHONE` ("Desktop Audio to Phone"): receives `KIND_AUDIO` QUIC
 *   datagrams, decodes Opus (or passes PCM S16LE directly), and plays through
 *   low-latency `AudioTrack`.
 */
class AudioPlugin(
    private val context: Context?,
    private val hasRecordPermission: () -> Boolean = {
        context != null &&
            context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED
    },
    private val onMicFgsChange: (Boolean) -> Unit = { enabled ->
        if (context != null) {
            if (enabled) {
                AnchorConnectionService.enableMicForeground(context)
            } else {
                AnchorConnectionService.disableMicForeground(context)
            }
        }
    },
    private val micPipelineFactory: ((MicConfig, AnchorCapability, AnchorDatagramFlow) -> Job)? = null,
) : Plugin {

    data class MicConfig(
        val codecValue: Int = AudioProtocol.CODEC_OPUS,
        val sampleRateHz: Int = DEFAULT_SAMPLE_RATE,
        val channels: Int = 1,
        val targetBitrateKbps: Int = 64,
        val aecEnabled: Boolean = true,
    )

    override val pluginId: String = "audioplugin"

    private val _isMicStreaming = MutableStateFlow(false)
    val isMicStreaming = _isMicStreaming.asStateFlow()
    private val _micStarting = MutableStateFlow(false)
    val micStarting = _micStarting.asStateFlow()
    private val _micPermissionRequest = MutableStateFlow<Long?>(null)
    val micPermissionRequest = _micPermissionRequest.asStateFlow()
    private var requestId = 0L
    private var pendingConfig: MicConfig? = null

    private val _isMicMuted = MutableStateFlow(false)
    val isMicMuted = _isMicMuted.asStateFlow()

    private val _isAecEnabled = MutableStateFlow(true)
    val isAecEnabled = _isAecEnabled.asStateFlow()

    private val _micGain = MutableStateFlow(1.0f)
    val micGain = _micGain.asStateFlow()
    private val _micBoostDb = MutableStateFlow(0)
    val micBoostDb = _micBoostDb.asStateFlow()
    private val _micPeak = MutableStateFlow(0)
    val micPeak = _micPeak.asStateFlow()
    internal val routing = context?.let { MicRouting(it) }

    fun setMicBoostDb(db: Int) {
        _micBoostDb.value = db.coerceIn(0, 18)
    }

    private val _isDesktopAudioPlaying = MutableStateFlow(false)
    val isDesktopAudioPlaying = _isDesktopAudioPlaying.asStateFlow()
    private val _playbackStarting = MutableStateFlow(false)
    val playbackStarting = _playbackStarting.asStateFlow()
    private var playbackRequest: Job? = null

    private val _lastError = MutableStateFlow<String?>(null)
    val lastError = _lastError.asStateFlow()

    private var pluginScope: CoroutineScope? = null
    @Volatile private var sdkSession: AnchorSession? = null
    @Volatile private var sdkCapability: AnchorCapability? = null

    private var micJob: Job? = null
    @Volatile private var micFlow: AnchorDatagramFlow? = null
    private val micSequence = AtomicLong(0)

    private var playbackJob: Job? = null
    @Volatile private var playbackFlow: AnchorDatagramFlow? = null
    @Volatile private var playbackSampleRate = DEFAULT_SAMPLE_RATE
    @Volatile private var playbackChannels = 2

    override fun start(scope: CoroutineScope) {
        pluginScope = scope
        routing?.start()
    }

    override fun stop() {
        onTransportStopped()
        routing?.stop()
    }

    fun attachSdkSession(session: AnchorSession, capability: AnchorCapability) {
        sdkSession = session
        sdkCapability = capability
    }

    fun onTransportStopped() {
        stopMicStreaming(sendStatus = false)
        stopDesktopPlayback()
        sdkSession = null
        sdkCapability = null
    }

    fun handleSdkRecord(event: AnchorSessionEvent) {
        val scope = pluginScope ?: return
        when (event) {
            is AnchorSessionEvent.CapabilityRecord -> {
                val cap = sdkCapability
                if (cap != null && event.capabilitySessionId != cap.sessionId) return
                when (event.typeUrl) {
                    AudioProtocol.CONTROL_TYPE_URL -> {
                        val ctrl = runCatching { AudioProtocol.decodeControl(event.payload) }
                            .getOrNull() ?: return
                        handleAudioControl(ctrl)
                    }
                    AudioProtocol.START_TYPE_URL -> {
                        val start = runCatching { AudioProtocol.decodeStart(event.payload) }
                            .getOrNull() ?: return
                        if (start.directionValue == AudioProtocol.DIRECTION_DESKTOP_TO_PHONE) {
                            playbackSampleRate = start.sampleRateHz.takeIf { it > 0 } ?: DEFAULT_SAMPLE_RATE
                            playbackChannels = start.channels.takeIf { it in 1..2 } ?: 2
                        } else if (start.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                            startMicStreaming(
                                MicConfig(
                                    codecValue = start.codecValue,
                                    sampleRateHz = start.sampleRateHz.takeIf { it > 0 } ?: DEFAULT_SAMPLE_RATE,
                                    channels = start.channels.takeIf { it in 1..2 } ?: 1,
                                    targetBitrateKbps = start.targetBitrateKbps.takeIf { it > 0 } ?: 64,
                                    aecEnabled = start.aecEnabled,
                                ),
                            )
                        }
                    }
                    AudioProtocol.STOP_TYPE_URL -> {
                        val stop = runCatching { AudioProtocol.decodeStop(event.payload) }
                            .getOrNull() ?: return
                        if (stop.directionValue == AudioProtocol.DIRECTION_DESKTOP_TO_PHONE) {
                            stopDesktopPlayback()
                        } else if (stop.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                            stopMicStreaming()
                        }
                    }
                }
            }
            is AnchorSessionEvent.DatagramFlowOpenRequested -> {
                val cap = sdkCapability ?: return
                val session = sdkSession ?: return
                if (event.capabilitySessionId != cap.sessionId ||
                    event.payloadTypeUrl != AudioProtocol.FRAME_TYPE_URL
                ) {
                    return
                }
                scope.launch(Dispatchers.IO) {
                    val flow = runCatching {
                        session.acceptDatagramFlow(event.requestId, event.flowId)
                    }.onFailure { Log.w(TAG, "Audio flow acceptance failed", it) }
                        .getOrNull() ?: return@launch
                    startDesktopPlayback(cap.sessionId, flow)
                }
            }
            is AnchorSessionEvent.DatagramFlowClosed -> {
                if (playbackFlow?.flowId == event.flowId) {
                    stopDesktopPlayback()
                }
            }
            else -> Unit
        }
    }

    internal fun handleAudioControl(ctrl: AudioProtocol.Control) {
        when (ctrl.kindValue) {
            AudioProtocol.CONTROL_START -> {
                if (ctrl.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                    _isMicMuted.value = ctrl.muted
                    _isAecEnabled.value = ctrl.aecEnabled
                    if (ctrl.gain.isFinite() && ctrl.gain > 0f) _micGain.value = ctrl.gain.coerceAtMost(4f)
                    startMicStreaming(
                        MicConfig(
                            codecValue = ctrl.codecValue.takeIf { it != 0 } ?: AudioProtocol.CODEC_OPUS,
                            sampleRateHz = ctrl.sampleRateHz.takeIf { it > 0 } ?: DEFAULT_SAMPLE_RATE,
                            channels = ctrl.channels.takeIf { it in 1..2 } ?: 1,
                            targetBitrateKbps = ctrl.targetBitrateKbps.takeIf { it > 0 } ?: 64,
                            aecEnabled = ctrl.aecEnabled,
                        ),
                    )
                }
            }
            AudioProtocol.CONTROL_STOP -> {
                if (ctrl.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                    stopMicStreaming()
                } else if (ctrl.directionValue == AudioProtocol.DIRECTION_DESKTOP_TO_PHONE) {
                    stopDesktopPlayback()
                }
            }
            AudioProtocol.CONTROL_SET_MUTE -> {
                if (ctrl.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                    _isMicMuted.value = ctrl.muted
                }
            }
            AudioProtocol.CONTROL_SET_AEC -> {
                if (ctrl.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                    _isAecEnabled.value = ctrl.aecEnabled
                }
            }
            AudioProtocol.CONTROL_SET_GAIN -> {
                if (ctrl.directionValue == AudioProtocol.DIRECTION_PHONE_TO_DESKTOP) {
                    if (ctrl.gain.isFinite()) _micGain.value = ctrl.gain.coerceIn(0f, 4f)
                }
            }
        }
    }

    @Synchronized
    fun finishMicPermission(id: Long, granted: Boolean) {
        if (_micPermissionRequest.value != id) return
        val config = pendingConfig ?: return
        pendingConfig = null
        _micPermissionRequest.value = null
        if (granted && hasRecordPermission()) {
            startMicStreaming(config)
        } else {
            _lastError.value = "Microphone permission denied"
            sendStatusAsync(
                direction = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                state = AudioProtocol.STATE_FAILED,
                error = "Microphone permission denied",
            )
        }
    }

    @Synchronized
    fun startMicStreaming(config: MicConfig = MicConfig()) {
        val scope = pluginScope ?: return
        if (!hasRecordPermission()) {
            pendingConfig = config
            if (_micPermissionRequest.value != null) return
            _lastError.value = null
            _micPermissionRequest.value = ++requestId
            sendStatusAsync(
                direction = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                state = AudioProtocol.STATE_STARTING,
                error = "Open Anchor on phone to allow microphone",
            )
            return
        }

        val cap = sdkCapability
        if (cap == null) {
            _lastError.value = "Audio capability not attached"
            return
        }

        stopMicStreaming(sendStatus = false)
        _lastError.value = null
        _micStarting.value = true
        onMicFgsChange(true)

        micJob = scope.launch(Dispatchers.IO) {
            try {
                val flow = cap.openDatagramFlow(AudioProtocol.FRAME_TYPE_URL)
                synchronized(this@AudioPlugin) {
                    if (!isActive) {
                        scope.launch { runCatching { flow.close() } }
                        return@launch
                    }
                    micFlow = flow
                }
                val customFactory = micPipelineFactory
                if (customFactory != null) {
                    customFactory(config, cap, flow).join()
                } else {
                    runMicCaptureLoop(config, cap, flow)
                }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (err: Exception) {
                synchronized(this@AudioPlugin) {
                    if (!isActive) return@launch
                    _lastError.value = err.message ?: "Microphone capture failed"
                    stopMicStreaming(sendStatus = false)
                    sendStatusAsync(
                        direction = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                        state = AudioProtocol.STATE_FAILED,
                        codec = config.codecValue,
                        sampleRate = config.sampleRateHz,
                        channels = config.channels,
                        error = _lastError.value.orEmpty(),
                    )
                }
            }
        }
    }

    @Synchronized
    fun stopMicStreaming(sendStatus: Boolean = true) {
        val wasActive = micJob != null
        val wasPending = pendingConfig != null
        pendingConfig = null
        _micPermissionRequest.value = null
        micJob?.cancel()
        micJob = null
        val flow = micFlow
        micFlow = null
        _micPeak.value = 0
        _micStarting.value = false
        _isMicStreaming.value = false
        if (wasActive) {
            onMicFgsChange(false)
        }
        if (flow != null) {
            pluginScope?.launch(Dispatchers.IO) { runCatching { flow.close() } }
        }
        if (sendStatus && (wasActive || wasPending)) {
            sendStatusAsync(
                direction = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                state = AudioProtocol.STATE_STOPPED,
            )
        }
    }

    @SuppressLint("MissingPermission")
    private suspend fun runMicCaptureLoop(
        config: MicConfig,
        cap: AnchorCapability,
        flow: AnchorDatagramFlow,
    ) {
        val channelConfig = if (config.channels <= 1) {
            AudioFormat.CHANNEL_IN_MONO
        } else {
            AudioFormat.CHANNEL_IN_STEREO
        }
        val frameBytes = (config.sampleRateHz * DEFAULT_FRAME_DURATION_MS / 1000) * config.channels * 2
        val minBuf = AudioRecord.getMinBufferSize(
            config.sampleRateHz,
            channelConfig,
            AudioFormat.ENCODING_PCM_16BIT,
        ).coerceAtLeast(frameBytes * 4)

        val recorder = AudioRecord(
            MediaRecorder.AudioSource.VOICE_COMMUNICATION,
            config.sampleRateHz,
            channelConfig,
            AudioFormat.ENCODING_PCM_16BIT,
            minBuf,
        )
        if (recorder.state != AudioRecord.STATE_INITIALIZED) {
            recorder.release()
            error("AudioRecord failed to initialize")
        }

        var aec: AcousticEchoCanceler? = null
        if (config.aecEnabled && AcousticEchoCanceler.isAvailable()) {
            runCatching {
                aec = AcousticEchoCanceler.create(recorder.audioSessionId)?.apply {
                    enabled = true
                }
            }
        }

        val opusEncoder = if (config.codecValue == AudioProtocol.CODEC_OPUS) {
            createOpusEncoder(config.sampleRateHz, config.channels, config.targetBitrateKbps)
        } else {
            null
        }
        val effectiveCodec = if (opusEncoder != null) {
            AudioProtocol.CODEC_OPUS
        } else {
            AudioProtocol.CODEC_PCM_S16LE
        }

        val pcmBuf = ByteArray(frameBytes)
        val info = MediaCodec.BufferInfo()

        try {
            synchronized(this) {
                if (micFlow !== flow) return
                routing?.attach(recorder)
                recorder.startRecording()
                check(recorder.recordingState == AudioRecord.RECORDSTATE_RECORDING)
                routing?.updateActive()
                _isMicStreaming.value = true
                _micStarting.value = false
                sendStatusAsync(
                    direction = AudioProtocol.DIRECTION_PHONE_TO_DESKTOP,
                    state = AudioProtocol.STATE_STREAMING,
                    codec = effectiveCodec,
                    sampleRate = config.sampleRateHz,
                    channels = config.channels,
                    bitrateKbps = if (effectiveCodec == AudioProtocol.CODEC_OPUS) {
                        config.targetBitrateKbps
                    } else {
                        (config.sampleRateHz * config.channels * 16) / 1000
                    },
                )
            }
            var peak = 0
            var meterFrames = 0
            while (micFlow === flow) {
                var offset = 0
                while (offset < frameBytes && micFlow === flow) {
                    val read = recorder.read(pcmBuf, offset, frameBytes - offset)
                    check(read >= 0) { "Microphone read failed: $read" }
                    offset += read
                }
                if (micFlow !== flow) break
                val muted = _isMicMuted.value
                if (!muted) {
                    val gain = _micGain.value * 10f.pow(_micBoostDb.value / 20f)
                    peak = maxOf(peak, amplifyMicPcm(pcmBuf, gain))
                }
                if (++meterFrames == 5) {
                    _micPeak.value = peak
                    peak = 0
                    meterFrames = 0
                }
                if (muted) continue

                val seq = micSequence.getAndIncrement()
                val ptsUs = seq * (DEFAULT_FRAME_DURATION_MS * 1000L)

                if (opusEncoder != null) {
                    val encoded = encodeOpusFrame(opusEncoder, info, pcmBuf, ptsUs)
                    if (encoded != null && encoded.isNotEmpty()) {
                        sendAudioFrame(
                            flow = flow,
                            capSessionId = cap.sessionId,
                            flags = VideoFrameProtocol.FLAG_AUDIO_OPUS,
                            seq = seq,
                            ptsUs = ptsUs,
                            payload = encoded,
                        )
                        continue
                    }
                }

                sendAudioFrame(
                    flow = flow,
                    capSessionId = cap.sessionId,
                    flags = VideoFrameProtocol.FLAG_AUDIO_PCM_S16LE,
                    seq = seq,
                    ptsUs = ptsUs,
                    payload = pcmBuf,
                )
            }
        } finally {
            routing?.detach(recorder)
            runCatching { recorder.stop() }
            runCatching { aec?.release() }
            runCatching { recorder.release() }
            runCatching { opusEncoder?.stop() }
            runCatching { opusEncoder?.release() }
        }
    }

    private fun sendAudioFrame(
        flow: AnchorDatagramFlow,
        capSessionId: Long,
        flags: Int,
        seq: Long,
        ptsUs: Long,
        payload: ByteArray,
    ) {
        val packets = VideoFrameProtocol.fragment(
            kind = VideoFrameProtocol.KIND_AUDIO,
            flags = flags,
            capabilitySessionId = capSessionId,
            flowId = flow.flowId,
            sequence = seq,
            presentationTimeUs = ptsUs,
            codecConfigId = 1L,
            payload = payload,
        )
        for (pkt in packets) {
            runCatching { flow.send(pkt) }
        }
    }

    fun requestDesktopPlayback(start: Boolean) {
        val cap = sdkCapability
        if (cap == null) {
            _lastError.value = "Audio is not connected yet"
            return
        }
        val direction = AudioProtocol.DIRECTION_DESKTOP_TO_PHONE
        _lastError.value = null
        if (!start) stopDesktopPlayback()
        _playbackStarting.value = start
        playbackRequest = pluginScope?.launch(Dispatchers.IO) {
            try {
                if (start) {
                    cap.sendRecord(AudioProtocol.START_TYPE_URL, AudioProtocol.encodeStart(
                        directionValue = direction, channels = 2, targetBitrateKbps = 128, aecEnabled = false,
                    ))
                    kotlinx.coroutines.delay(8000)
                    if (_playbackStarting.value) {
                        _playbackStarting.value = false
                        _lastError.value = "Desktop audio did not start. Check the desktop connection."
                    }
                } else {
                    cap.sendRecord(AudioProtocol.STOP_TYPE_URL, AudioProtocol.encodeStop(direction))
                }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                _playbackStarting.value = false
                _lastError.value = e.message ?: "Unable to control desktop audio"
            }
        }
    }

    private fun startDesktopPlayback(capSessionId: Long, flow: AnchorDatagramFlow) {
        stopDesktopPlayback()
        val scope = pluginScope ?: return
        playbackFlow = flow
        _isDesktopAudioPlaying.value = true

        playbackJob = scope.launch(Dispatchers.IO) {
            val sampleRate = playbackSampleRate
            val channels = playbackChannels
            val channelMask = if (channels <= 1) {
                AudioFormat.CHANNEL_OUT_MONO
            } else {
                AudioFormat.CHANNEL_OUT_STEREO
            }
            val minBuf = AudioTrack.getMinBufferSize(
                sampleRate,
                channelMask,
                AudioFormat.ENCODING_PCM_16BIT,
            ).coerceAtLeast(sampleRate * channels * 2 / 25) // >= 40ms

            val track = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build(),
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRate)
                        .setChannelMask(channelMask)
                        .build(),
                )
                .setBufferSizeInBytes(minBuf)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .build()

            var opusDecoder: MediaCodec? = null
            val info = MediaCodec.BufferInfo()
            val partials = LinkedHashMap<Long, Pair<Int, Array<ByteArray?>>>()

            try {
                track.play()
                var firstWrite = true
                Log.i(TAG, "Desktop playback started: flow=${flow.flowId} rate=$sampleRate channels=$channels")
                sendStatusAsync(
                    direction = AudioProtocol.DIRECTION_DESKTOP_TO_PHONE,
                    state = AudioProtocol.STATE_STREAMING,
                    sampleRate = sampleRate,
                    channels = channels,
                )
                while (isActive && playbackFlow === flow) {
                    val raw = flow.receive(1) { true }
                    val pkt = VideoFrameProtocol.decode(raw) ?: continue
                    if (pkt.header.kind != VideoFrameProtocol.KIND_AUDIO ||
                        pkt.header.capabilitySessionId != capSessionId ||
                        pkt.header.flowId != flow.flowId
                    ) {
                        continue
                    }

                    val assembled = if (pkt.header.fragmentCount == 1) {
                        pkt.payload
                    } else {
                        if (partials.size >= 16 && !partials.containsKey(pkt.header.sequence)) {
                            partials.remove(partials.keys.first())
                        }
                        val entry = partials.getOrPut(pkt.header.sequence) {
                            pkt.header.fragmentCount to arrayOfNulls(pkt.header.fragmentCount)
                        }
                        if (entry.first != pkt.header.fragmentCount) {
                            partials.remove(pkt.header.sequence)
                            continue
                        }
                        entry.second[pkt.header.fragmentIndex] = pkt.payload
                        if (entry.second.any { it == null }) continue
                        partials.remove(pkt.header.sequence)
                        val total = entry.second.sumOf { it!!.size }
                        val merged = ByteArray(total)
                        var pos = 0
                        for (part in entry.second) {
                            val bytes = part!!
                            System.arraycopy(bytes, 0, merged, pos, bytes.size)
                            pos += bytes.size
                        }
                        merged
                    }

                    val pcm = if ((pkt.header.flags and VideoFrameProtocol.FLAG_AUDIO_OPUS) != 0) {
                        if (opusDecoder == null) {
                            opusDecoder = createOpusDecoder(sampleRate, channels)
                        }
                        val dec = opusDecoder ?: continue
                        decodeOpusFrame(dec, info, assembled, pkt.header.presentationTimeUs) ?: continue
                    } else {
                        assembled
                    }

                    var offset = 0
                    while (offset < pcm.size && isActive) {
                        val written = track.write(pcm, offset, pcm.size - offset, AudioTrack.WRITE_BLOCKING)
                        check(written > 0) { "AudioTrack write failed: $written" }
                        offset += written
                        if (firstWrite) {
                            Log.i(TAG, "First desktop audio written: $written bytes")
                            firstWrite = false
                        }
                    }
                }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                Log.w(TAG, "Desktop playback failed on flow ${flow.flowId}", e)
            } finally {
                runCatching { track.stop() }
                runCatching { track.release() }
                runCatching { opusDecoder?.stop() }
                runCatching { opusDecoder?.release() }
                Log.i(TAG, "Desktop playback ended: flow=${flow.flowId} active=$isActive current=${playbackFlow?.flowId}")
                if (playbackFlow === flow) {
                    _isDesktopAudioPlaying.value = false
                    sendStatusAsync(
                        direction = AudioProtocol.DIRECTION_DESKTOP_TO_PHONE,
                        state = AudioProtocol.STATE_STOPPED,
                    )
                }
            }
        }
    }

    fun stopDesktopPlayback() {
        playbackRequest?.cancel()
        playbackRequest = null
        _playbackStarting.value = false
        playbackJob?.cancel()
        playbackJob = null
        val flow = playbackFlow
        playbackFlow = null
        _isDesktopAudioPlaying.value = false
        if (flow != null) {
            pluginScope?.launch(Dispatchers.IO) { runCatching { flow.close() } }
        }
    }

    private fun sendStatusAsync(
        direction: Int,
        state: Int,
        codec: Int = AudioProtocol.CODEC_OPUS,
        sampleRate: Int = DEFAULT_SAMPLE_RATE,
        channels: Int = 1,
        bitrateKbps: Int = 0,
        error: String = "",
    ) {
        val cap = sdkCapability ?: return
        val scope = pluginScope ?: return
        val payload = AudioProtocol.encodeStatus(
            directionValue = direction,
            stateValue = state,
            codecValue = codec,
            sampleRateHz = sampleRate,
            channels = channels,
            bitrateKbps = bitrateKbps,
            muted = _isMicMuted.value,
            errorMessage = error,
        )
        scope.launch(Dispatchers.IO) {
            runCatching { cap.sendRecord(AudioProtocol.STATUS_TYPE_URL, payload) }
        }
    }

    private fun createOpusEncoder(sampleRate: Int, channels: Int, bitrateKbps: Int): MediaCodec? =
        runCatching {
            val format = MediaFormat.createAudioFormat(
                MediaFormat.MIMETYPE_AUDIO_OPUS,
                sampleRate,
                channels,
            ).apply {
                setInteger(MediaFormat.KEY_BIT_RATE, bitrateKbps * 1000)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, sampleRate * channels * 2 / 25)
            }
            MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS).apply {
                configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                start()
            }
        }.getOrNull()

    private fun encodeOpusFrame(
        encoder: MediaCodec,
        info: MediaCodec.BufferInfo,
        pcm: ByteArray,
        ptsUs: Long,
    ): ByteArray? = runCatching {
        val inIdx = encoder.dequeueInputBuffer(5_000)
        if (inIdx >= 0) {
            val inBuf = encoder.getInputBuffer(inIdx) ?: return null
            inBuf.clear()
            inBuf.put(pcm)
            encoder.queueInputBuffer(inIdx, 0, pcm.size, ptsUs, 0)
        }
        val outIdx = encoder.dequeueOutputBuffer(info, 5_000)
        if (outIdx >= 0) {
            val outBuf = encoder.getOutputBuffer(outIdx)
            val result = if (outBuf != null && info.size > 0 &&
                (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0
            ) {
                ByteArray(info.size).also { dst ->
                    outBuf.position(info.offset)
                    outBuf.get(dst)
                }
            } else {
                null
            }
            encoder.releaseOutputBuffer(outIdx, false)
            result
        } else {
            null
        }
    }.getOrNull()

    private fun createOpusDecoder(sampleRate: Int, channels: Int): MediaCodec? =
        runCatching {
            val opusHead = ByteBuffer.allocate(19).order(java.nio.ByteOrder.LITTLE_ENDIAN).apply {
                put("OpusHead".toByteArray(Charsets.US_ASCII))
                put(1.toByte()) // version
                put(channels.toByte())
                putShort(0) // pre-skip
                putInt(sampleRate)
                putShort(0) // output gain
                put(0.toByte()) // channel mapping family
            }.array()
            val format = MediaFormat.createAudioFormat(
                MediaFormat.MIMETYPE_AUDIO_OPUS,
                sampleRate,
                channels,
            ).apply {
                setByteBuffer("csd-0", ByteBuffer.wrap(opusHead))
                setByteBuffer("csd-1", ByteBuffer.allocate(8))
                setByteBuffer("csd-2", ByteBuffer.allocate(8))
            }
            MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS).apply {
                configure(format, null, null, 0)
                start()
            }
        }.getOrNull()

    private fun decodeOpusFrame(
        decoder: MediaCodec,
        info: MediaCodec.BufferInfo,
        opus: ByteArray,
        ptsUs: Long,
    ): ByteArray? = runCatching {
        val inIdx = decoder.dequeueInputBuffer(5_000)
        if (inIdx >= 0) {
            val inBuf = decoder.getInputBuffer(inIdx) ?: return null
            inBuf.clear()
            inBuf.put(opus)
            decoder.queueInputBuffer(inIdx, 0, opus.size, ptsUs, 0)
        }
        val outIdx = decoder.dequeueOutputBuffer(info, 5_000)
        if (outIdx >= 0) {
            val outBuf = decoder.getOutputBuffer(outIdx)
            val result = if (outBuf != null && info.size > 0) {
                ByteArray(info.size).also { dst ->
                    outBuf.position(info.offset)
                    outBuf.get(dst)
                }
            } else {
                null
            }
            decoder.releaseOutputBuffer(outIdx, false)
            result
        } else {
            null
        }
    }.getOrNull()
}
