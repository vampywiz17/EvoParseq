package app.evoparseq.tv

import android.app.Activity
import android.os.Bundle
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
import java.util.concurrent.CountDownLatch

/** Dedicated offline APK only. No account model or user profile is opened. */
object VideoReferenceNative {
    init { System.loadLibrary("evoparseq_tv") }
    fun choices(): String = DecoderInventory.choices()
    external fun describe(index: Int, choices: String): String
    external fun start(index: Int, surface: Surface, choices: String): String
    external fun submit(frame: Int): String
    external fun poll(): String
    external fun check(pixels: IntArray): String
    external fun stop(): String
}

class VideoReferenceActivity : Activity() {
    lateinit var surface: SurfaceView
    val ready = CountDownLatch(1)
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        surface = SurfaceView(this)
        surface.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) = Unit
            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) { ready.countDown() }
            override fun surfaceDestroyed(holder: SurfaceHolder) = Unit
        })
        val container = FrameLayout(this)
        container.addView(surface, FrameLayout.LayoutParams(intent.getIntExtra("width", 0), intent.getIntExtra("height", 0), android.view.Gravity.CENTER))
        setContentView(container)
    }
}
