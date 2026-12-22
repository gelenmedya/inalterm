package com.inalterm.remote

import android.os.Build
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** The terminal's own background, so the glass and the grid meet without a seam. */
val TerminalBg = Color(0xFF1E1E20)
val Accent = Color(0xFF7CC4FF)

private val scheme = darkColorScheme(
    primary = Accent,
    onPrimary = Color(0xFF00243D),
    secondary = Color(0xFFB5E890),
    background = Color(0xFF15161B),
    surface = Color(0xFF1B1C22),
    onSurface = Color(0xFFE8E8EC),
    onBackground = Color(0xFFE8E8EC),
    error = Color(0xFFFF7B86),
)

@Composable
fun InalTheme(content: @Composable () -> Unit) = MaterialTheme(colorScheme = scheme) {
    // text outside a Surface would be black on the dark backdrop
    androidx.compose.runtime.CompositionLocalProvider(androidx.compose.material3.LocalContentColor provides scheme.onBackground, content = content)
}

/**
 * inalterm's HyperGlass look: a dark backdrop of soft coloured light that everything else floats on. On Android 12+
 * the light is blurred with a RenderEffect; below that it is a plain soft gradient (the panels are translucent either
 * way).
 */
@Composable
fun GlassBackdrop(content: @Composable BoxScope.() -> Unit) {
    Box(Modifier.fillMaxSize().background(Color(0xFF15161B))) {
        val blurred = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) Modifier.blur(60.dp) else Modifier
        Canvas(Modifier.fillMaxSize().then(blurred)) {
            fun blob(c: Color, x: Float, y: Float, r: Float) =
                drawCircle(Brush.radialGradient(listOf(c, Color.Transparent), Offset(x * size.width, y * size.height), r * size.width), r * size.width, Offset(x * size.width, y * size.height))
            blob(Color(0x663D7BFF), 0.15f, 0.12f, 0.75f)
            blob(Color(0x55B05CFF), 0.95f, 0.45f, 0.7f)
            blob(Color(0x4400C2A8), 0.3f, 0.95f, 0.8f)
        }
        content()
    }
}

/** A frosted panel: translucent fill, a light edge that is brighter at the top. */
fun Modifier.glass(shape: Shape = RoundedCornerShape(22.dp), tint: Color = Color.White, alpha: Float = 0.09f): Modifier =
    this.clip(shape)
        .background(tint.copy(alpha = alpha), shape)
        .border(1.dp, Brush.verticalGradient(listOf(Color.White.copy(alpha = 0.28f), Color.White.copy(alpha = 0.06f))), shape)

fun roundedGlass(radius: Dp) = RoundedCornerShape(radius)
