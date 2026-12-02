package app.evoparseq.tv

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.graphics.Bitmap
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import org.json.JSONObject
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** OS capture/dispatch only: references, acceptance and deadlines live in Rust. */
class VideoReferenceInstrumentation : Instrumentation() {
    override fun onCreate(arguments: Bundle?) { super.onCreate(arguments); start() }
    private fun decoded(text: String): JSONObject = JSONObject(text).also { check(!it.has("error")) { it.toString() } }
    override fun onStart() {
        val result = Bundle()
        var supported = 0
        var unsupported = 0
        try {
            val choices = VideoReferenceNative.choices()
            for (index in 0..2) {
                val info = decoded(VideoReferenceNative.describe(index, choices))
                if (!info.isNull("unsupported")) {
                    result.putString("case$index", "UNSUPPORTED: ${info.getString("unsupported")}")
                    unsupported++
                    continue
                }
                val width = info.getInt("width")
                val height = info.getInt("height")
                val activity = startActivitySync(Intent(targetContext, VideoReferenceActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK).putExtra("width", width).putExtra("height", height)) as VideoReferenceActivity
                try {
                    check(activity.ready.await(info.getLong("timeout_ms"), TimeUnit.MILLISECONDS)) { "Surface unavailable" }
                    decoded(VideoReferenceNative.start(index, activity.surface.holder.surface, choices))
                    for (frame in 0 until info.getInt("frames")) {
                        val submitted = decoded(VideoReferenceNative.submit(frame))
                        if (!submitted.getBoolean("capture")) continue
                        while (true) {
                            val state = decoded(VideoReferenceNative.poll())
                            if (!state.getBoolean("ready")) { Thread.sleep(10); continue }
                            val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                            val done = CountDownLatch(1)
                            try {
                                var status = PixelCopy.ERROR_UNKNOWN
                                PixelCopy.request(activity.surface, bitmap, { code -> status = code; done.countDown() }, Handler(Looper.getMainLooper()))
                                check(done.await(state.getLong("remaining_ms"), TimeUnit.MILLISECONDS)) { "PixelCopy did not finish" }
                                if (status == PixelCopy.ERROR_SOURCE_NO_DATA) { Thread.sleep(10); continue }
                                check(status == PixelCopy.SUCCESS) { "PixelCopy error $status" }
                                val pixels = IntArray(width * height)
                                bitmap.getPixels(pixels, 0, width, 0, 0, width, height)
                                val report = decoded(VideoReferenceNative.check(pixels))
                                if (report.getBoolean("matched")) break
                            } finally {
                                // PixelCopy may still own the destination after our timeout.
                                // Let Android reclaim that bitmap after the async request ends.
                                if (done.count == 0L) bitmap.recycle()
                            }
                            Thread.sleep(10)
                        }
                    }
                    supported++
                    result.putString("case$index", "PASS: ${info.getString("name")}; last decoded frame checked; RGB8 capture; ten-bit precision unverified")
                } finally {
                    try { decoded(VideoReferenceNative.stop()) }
                    finally { runOnMainSync { activity.finish() } }
                }
            }
            result.putInt("supported_cases", supported)
            result.putInt("unsupported_cases", unsupported)
            // No runnable hardware case is not a successful hardware test.
            finish(if (supported > 0) Activity.RESULT_OK else Activity.RESULT_CANCELED, result)
        } catch (failure: Throwable) {
            result.putString("error", failure.stackTraceToString())
            finish(Activity.RESULT_CANCELED, result)
        }
    }
}
