package com.inalterm.remote

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import uniffi.inal_mobile.EmojiDrawer
import java.nio.ByteBuffer

/**
 * Colour emoji the core's swash cannot read: the system's Noto Color Emoji is COLR v1 from Android 13 (CBDT before,
 * which swash reads itself), and android.graphics draws both.
 */
class CanvasEmoji : EmojiDrawer {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)

    override fun draw(text: String, px: Float, width: UInt, height: UInt, baseline: Float): ByteArray {
        val w = width.toInt()
        val h = height.toInt()
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bmp)
        paint.textSize = px * 0.92f
        val advance = paint.measureText(text)
        canvas.drawText(text, (w - advance) / 2f, baseline, paint)
        // premultiplied RGBA in memory order, as the core wants
        val buf = ByteBuffer.allocate(w * h * 4)
        bmp.copyPixelsToBuffer(buf)
        bmp.recycle()
        return buf.array()
    }
}
