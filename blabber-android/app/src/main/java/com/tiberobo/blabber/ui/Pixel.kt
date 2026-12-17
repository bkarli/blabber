package com.tiberobo.blabber.ui

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.tiberobo.blabber.BlabberApplication
import com.tiberobo.blabber.SoundPlayer
import kotlin.math.roundToInt

/** Visual state of a pixel frame (`PxState` in pixel-ui.ts). */
enum class PxState(val token: String) {
    NORMAL("normal"), HOVERED("hovered"), CLICKED("pressed"), DISABLED("disabled"),
    SELECTED("selected"), FOCUSED("focused"),
}

/** Inset in source sprite pixels (top, right, bottom, left, like CSS). */
data class PxInsets(val t: Float = 0f, val r: Float = 0f, val b: Float = 0f, val l: Float = 0f)

/** A 9-slice frame, as `FRAMES` in pixel-ui.ts with the mobile metrics. */
data class FrameDef(
    val sprite: String? = null,
    val stateAliases: Map<PxState, PxState> = emptyMap(),
    val slice: PxInsets = PxInsets(),
    val padding: PxInsets = PxInsets(),
    val minHeight: Float? = null,
    val height: Float? = null,
    val width: Float? = null,
    val shift: Map<PxState, Float> = emptyMap(),
) {
    /** The sprite state actually drawn, with the fallbacks of `drawnState()`. */
    fun drawnState(state: PxState, spriteName: String): PxState {
        val want = stateAliases[state] ?: state
        if (PixelSprite.frame(spriteName, want) != null) return want
        if (state == PxState.SELECTED) return drawnState(PxState.HOVERED, spriteName)
        return stateAliases[PxState.NORMAL] ?: PxState.NORMAL
    }
}

object Frames {
    private val buttonSlice = PxInsets(8f, 9f, 11f, 6f)
    private val buttonPad = PxInsets(1f, 5f, 5f, 5f)
    private val buttonShift = mapOf(PxState.HOVERED to 1f, PxState.CLICKED to 3f)
    private val selectedIsClicked = mapOf(PxState.SELECTED to PxState.CLICKED)
    private val one = PxInsets(1f, 1f, 1f, 1f)
    private val three = PxInsets(3f, 3f, 3f, 3f)

    val all: Map<String, FrameDef> = mapOf(
        "button" to FrameDef(slice = buttonSlice, padding = buttonPad, height = 27f, shift = buttonShift),
        "bigbutton" to FrameDef(sprite = "button", slice = buttonSlice, padding = buttonPad, height = 34f, shift = buttonShift),
        "tab" to FrameDef(sprite = "button", stateAliases = selectedIsClicked, slice = buttonSlice, padding = buttonPad,
            height = 27f, shift = buttonShift),
        "spacebutton" to FrameDef(sprite = "button", stateAliases = selectedIsClicked, slice = buttonSlice,
            padding = PxInsets(1f, 0f, 5f, 0f), width = 24f, height = 27f, shift = buttonShift),
        "ghostbutton" to FrameDef(stateAliases = mapOf(PxState.CLICKED to PxState.HOVERED), width = 12f, height = 12f),
        "ghostrow" to FrameDef(sprite = "ghostbutton", stateAliases = mapOf(PxState.CLICKED to PxState.HOVERED),
            slice = three, padding = PxInsets(0f, 5f, 0f, 5f), height = 24f),
        "bubble" to FrameDef(slice = one, padding = PxInsets(6f, 7f, 6f, 7f)),
        "ownbubble" to FrameDef(slice = one, padding = PxInsets(6f, 7f, 6f, 7f)),
        "media" to FrameDef(sprite = "bubble", slice = one, padding = one),
        "ownmedia" to FrameDef(sprite = "ownbubble", slice = one, padding = one),
        "avatar" to FrameDef(sprite = "bubble", slice = one),
        "ownavatar" to FrameDef(sprite = "ownbubble", slice = one),
        "select" to FrameDef(slice = three, padding = PxInsets(3f, 8f, 3f, 8f), height = 26f),
        "selectlist" to FrameDef(slice = three, padding = PxInsets(2f, 2f, 2f, 2f)),
        "panel" to FrameDef(slice = PxInsets(3f, 4f, 4f, 3f)),
        "segment" to FrameDef(slice = three, padding = one),
        "chatsegment" to FrameDef(slice = three, padding = one),
        "text" to FrameDef(slice = three, padding = PxInsets(3f, 8f, 3f, 8f), height = 26f),
        "textarea" to FrameDef(sprite = "text", slice = three, padding = PxInsets(5f, 8f, 5f, 8f)),
        "sendbutton" to FrameDef(stateAliases = mapOf(PxState.DISABLED to PxState.CLICKED),
            padding = PxInsets(6f, 0f, 9.5f, 0f), width = 23f, height = 29f, shift = buttonShift),
    )
}

/** The sprites, icons and logo, loaded once from the assets shared with iOS. */
object PixelSprite {
    private val cache = HashMap<String, ImageBitmap?>()

    private fun load(path: String): ImageBitmap? = cache.getOrPut(path) {
        runCatching {
            BlabberApplication.instance.assets.open(path).use { BitmapFactory.decodeStream(it)?.asImageBitmap() }
        }.getOrNull()
    }

    fun frame(name: String, state: PxState) = load("ui/${name}_${state.token}.png")
    fun icon(name: String) = load("icons/$name.png")
    fun logo() = load("logo.png")
}

/** Draws [img] stretched over the whole area as a 9-slice, nearest-neighbor. */
fun DrawScope.drawNineSlice(img: ImageBitmap, slice: PxInsets, scale: Float) {
    val w = img.width
    val h = img.height
    val xs = intArrayOf(0, slice.l.toInt(), w - slice.r.toInt(), w)
    val ys = intArrayOf(0, slice.t.toInt(), h - slice.b.toInt(), h)
    val dxs = floatArrayOf(0f, slice.l * scale, size.width - slice.r * scale, size.width)
    val dys = floatArrayOf(0f, slice.t * scale, size.height - slice.b * scale, size.height)
    for (i in 0..2) for (j in 0..2) {
        val sw = xs[i + 1] - xs[i]
        val sh = ys[j + 1] - ys[j]
        val dx = dxs[i].roundToInt()
        val dy = dys[j].roundToInt()
        val dw = dxs[i + 1].roundToInt() - dx
        val dh = dys[j + 1].roundToInt() - dy
        if (sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0) continue
        drawImage(
            img,
            srcOffset = IntOffset(xs[i], ys[j]), srcSize = IntSize(sw, sh),
            dstOffset = IntOffset(dx, dy), dstSize = IntSize(dw, dh),
            filterQuality = FilterQuality.None,
        )
    }
}

private fun Float.px(): Dp = (this * Theme.PX).dp

/**
 * Wraps the content in the named pixel frame: fixed size from the frame,
 * the 9-slice sprite behind, and the frame's padding with the per-state
 * vertical shift (`frameStyle()` in pixel-ui.ts).
 */
fun Modifier.pxFrame(name: String, state: PxState = PxState.NORMAL): Modifier = composed {
    val def = Frames.all[name] ?: FrameDef()
    val spriteName = def.sprite ?: name
    val drawn = def.drawnState(state, spriteName)
    val img = PixelSprite.frame(spriteName, drawn)
    val dy = def.shift[drawn] ?: 0f
    val sized = when {
        def.width != null && def.height != null -> Modifier.size(def.width.px(), def.height.px())
        def.height != null -> Modifier.height(def.height.px())
        def.minHeight != null -> Modifier.heightIn(min = def.minHeight.px())
        else -> Modifier
    }
    this
        .then(sized)
        .drawBehind { if (img != null) drawNineSlice(img, def.slice, Theme.PX * density) }
        .padding(
            start = def.padding.l.px(),
            top = (def.padding.t + dy).px(),
            end = def.padding.r.px(),
            bottom = (def.padding.b - dy).coerceAtLeast(0f).px(),
        )
}

/** A 1-art-pixel panel divider (`px-line-*`). */
@Composable
fun PxLine(vertical: Boolean = false) {
    Box(
        Modifier
            .background(Theme.line)
            .then(if (vertical) Modifier.width(Theme.px).fillMaxHeight() else Modifier.height(Theme.px).fillMaxWidth())
    )
}

/** A tinted pixel icon from `icons/`, its png size times [Theme.ICON_PX] times [scale]. */
@Composable
fun PxIcon(name: String, modifier: Modifier = Modifier, scale: Float = 1f, color: Color = Theme.foreground) {
    val img = PixelSprite.icon(name) ?: return
    val k = Theme.ICON_PX * scale
    Image(
        bitmap = img,
        contentDescription = null,
        modifier = modifier.size((img.width * k).dp, (img.height * k).dp),
        contentScale = ContentScale.FillBounds,
        colorFilter = ColorFilter.tint(color),
        filterQuality = FilterQuality.None,
    )
}

/** Plays the click sound whenever [interaction] gets pressed. */
@Composable
private fun ClickSound(interaction: MutableInteractionSource, enabled: Boolean = true) {
    val pressed by interaction.collectIsPressedAsState()
    LaunchedEffect(pressed) { if (pressed && enabled) SoundPlayer.play(SoundPlayer.Effect.CLICK) }
}

/** A pixel-framed button (`PxButton.vue`): pressed, selected and disabled sprites. */
@Composable
fun PxButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    frame: String = "button",
    selected: Boolean = false,
    fill: Boolean = true,
    enabled: Boolean = true,
    sound: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    ClickSound(interaction, enabled && sound)
    val state = when {
        !enabled -> PxState.DISABLED
        pressed -> PxState.CLICKED
        selected -> PxState.SELECTED
        else -> PxState.NORMAL
    }
    CompositionLocalProvider(
        LocalContentColor provides if (enabled) Theme.foreground else Theme.mutedFg,
        LocalTextStyle provides Theme.font(16f, color = Color.Unspecified),
    ) {
        Row(
            modifier
                .then(if (fill) Modifier.fillMaxWidth() else Modifier)
                .clickable(interaction, indication = null, enabled = enabled, onClick = onClick)
                .pxFrame(frame, state),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically,
            content = content,
        )
    }
}

@Composable
fun PxButton(
    title: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    frame: String = "button",
    selected: Boolean = false,
    fill: Boolean = true,
    enabled: Boolean = true,
    color: Color = Color.Unspecified,
) = PxButton(onClick, modifier, frame, selected, fill, enabled) {
    Text(title, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/** A borderless icon button in a 44dp tap target, with the click sound. */
@Composable
fun PxIconButton(
    icon: String,
    modifier: Modifier = Modifier,
    color: Color = Theme.foreground,
    scale: Float = 1f,
    size: Dp = 44.dp,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    ClickSound(interaction, enabled)
    Box(
        modifier
            .size(size)
            .clickable(interaction, indication = null, enabled = enabled, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        PxIcon(icon, Modifier.alpha(if (pressed || !enabled) 0.6f else 1f), scale, color)
    }
}

/** A pixel-framed text field (`PxTextField.vue`), with a focused sprite. */
@Composable
fun PxTextField(
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    placeholder: String = "",
    secure: Boolean = false,
    multiline: Boolean = false,
    imeAction: ImeAction = ImeAction.Done,
    onSubmit: () -> Unit = {},
    onFocusChange: (Boolean) -> Unit = {},
) {
    var focused by remember { mutableStateOf(false) }
    val style = if (multiline) Theme.font(13f).copy(fontFamily = FontFamily.Monospace, lineHeight = 17.sp) else Theme.font(16f)
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        modifier = modifier
            .fillMaxWidth()
            .onFocusChanged { focused = it.isFocused; onFocusChange(it.isFocused) }
            .pxFrame(if (multiline) "textarea" else "text", if (focused) PxState.FOCUSED else PxState.NORMAL),
        textStyle = style,
        cursorBrush = SolidColor(Theme.foreground),
        singleLine = !multiline,
        minLines = if (multiline) 4 else 1,
        maxLines = if (multiline) 4 else 1,
        visualTransformation = if (secure) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = KeyboardOptions(
            capitalization = KeyboardCapitalization.None,
            autoCorrectEnabled = false,
            keyboardType = if (secure) KeyboardType.Password else KeyboardType.Text,
            imeAction = if (multiline) ImeAction.Default else imeAction,
        ),
        // Next keeps its default (focus the next field)
        keyboardActions = KeyboardActions(onDone = { onSubmit() }, onGo = { onSubmit() }, onSend = { onSubmit() }),
        decorationBox = { inner ->
            Box(contentAlignment = Alignment.CenterStart) {
                if (value.isEmpty() && placeholder.isNotEmpty()) {
                    Text(placeholder, style = style.copy(color = Theme.mutedFg.copy(alpha = 0.6f)), maxLines = 1)
                }
                inner()
            }
        },
    )
}

/** A form label above a field. */
@Composable
fun PxLabel(text: String) = Text(text, style = Theme.font(15.5f))

/** Uppercase section heading (ROOMS / CHANNELS / N MEMBERS). */
@Composable
fun SectionTitle(text: String, color: Color, size: Float = 14f) =
    Text(text.uppercase(), style = Theme.font(size, bold = true, color = color).copy(letterSpacing = 0.6.sp), maxLines = 1)

/** Padding helper: iOS-style horizontal + vertical. */
fun Modifier.padH(dp: Int) = padding(horizontal = dp.dp)
