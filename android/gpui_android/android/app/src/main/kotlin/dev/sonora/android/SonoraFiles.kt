package dev.sonora.android

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.util.Log
import java.io.File

/**
 * Storage Access Framework file prompts, the Android answer to the desktop file dialog.
 *
 * GPUI's prompt API deals in filesystem paths, and the local provider scans real folders,
 * so a picked tree or file is copied into app storage and the copy's path is what Rust
 * receives. Re-picking the same folder refreshes the copy, skipping files whose size
 * already matches. A create prompt returns a staging path at once and a watcher copies
 * the finished file to the chosen document once its size settles.
 */
object SonoraFiles {
    const val REQUEST = 4711
    const val MODE_TREE = 0
    const val MODE_FILES = 1
    const val MODE_CREATE = 2

    private val KEEP_EXTENSIONS = setOf(
        "mp3", "flac", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "aiff", "aif",
        "aifc", "wv", "webm", "m3u", "m3u8", "lrc", "jpg", "jpeg", "png", "webp",
    )

    @Volatile
    private var result: String? = null
    private var mode = MODE_TREE

    /** Launches the system picker. False when no Activity can take it. */
    fun start(activity: Activity?, mode: Int, multiple: Boolean, name: String?): Boolean {
        if (activity == null) return false
        this.mode = mode
        result = null
        val intent = when (mode) {
            MODE_TREE -> Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                addFlags(
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                )
            }
            MODE_CREATE -> Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = if (name?.endsWith(".txt") == true) "text/plain" else "*/*"
                putExtra(Intent.EXTRA_TITLE, name ?: "sonora-export")
            }
            else -> Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple)
            }
        }
        return try {
            @Suppress("DEPRECATION")
            activity.startActivityForResult(intent, REQUEST)
            true
        } catch (e: Exception) {
            Log.w("SonoraFiles", "cannot launch picker: $e")
            false
        }
    }

    /** The finished prompt's paths, newline-joined; "" for cancel, null while pending. */
    fun take(): String? {
        val ready = result
        if (ready != null) result = null
        return ready
    }

    /** Handles the picker result. True when it was ours. */
    fun onResult(activity: Activity, request: Int, code: Int, data: Intent?): Boolean {
        if (request != REQUEST) return false
        if (code != Activity.RESULT_OK || data == null) {
            result = ""
            return true
        }
        when (mode) {
            MODE_TREE -> {
                val uri = data.data
                if (uri == null) {
                    result = ""
                } else {
                    try {
                        activity.contentResolver.takePersistableUriPermission(
                            uri, Intent.FLAG_GRANT_READ_URI_PERMISSION
                        )
                    } catch (e: Exception) {
                        Log.w("SonoraFiles", "persist permission failed: $e")
                    }
                    Thread { result = copyTree(activity, uri) }.start()
                }
            }
            MODE_CREATE -> {
                val uri = data.data
                if (uri == null) {
                    result = ""
                } else {
                    result = stageCreate(activity, uri)
                }
            }
            else -> {
                val uris = mutableListOf<Uri>()
                data.clipData?.let { clip ->
                    for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let(uris::add)
                }
                if (uris.isEmpty()) data.data?.let(uris::add)
                Thread { result = copyFiles(activity, uris) }.start()
            }
        }
        return true
    }

    private fun displayName(activity: Activity, uri: Uri, fallback: String): String {
        try {
            activity.contentResolver.query(
                uri, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    cursor.getString(0)?.takeIf { it.isNotBlank() }?.let { return it }
                }
            }
        } catch (e: Exception) {
            Log.w("SonoraFiles", "display name failed: $e")
        }
        return fallback
    }

    private fun safeName(name: String): String =
        name.replace(Regex("[/\\\\:*?\"<>|]"), "_").ifBlank { "folder" }

    private fun copyTree(activity: Activity, tree: Uri): String {
        return try {
            val rootId = DocumentsContract.getTreeDocumentId(tree)
            val rootUri = DocumentsContract.buildDocumentUriUsingTree(tree, rootId)
            val rootName = safeName(displayName(activity, rootUri, "music"))
            val base = activity.getExternalFilesDir(null) ?: activity.filesDir
            val dest = File(base, "local-import/$rootName-${Integer.toHexString(tree.toString().hashCode())}")
            dest.mkdirs()
            var copied = 0
            val stack = ArrayDeque<Pair<String, File>>()
            stack.add(rootId to dest)
            while (stack.isNotEmpty()) {
                val (parentId, parentDir) = stack.removeLast()
                val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentId)
                activity.contentResolver.query(
                    children,
                    arrayOf(
                        DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                        DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                        DocumentsContract.Document.COLUMN_MIME_TYPE,
                        DocumentsContract.Document.COLUMN_SIZE,
                    ),
                    null, null, null,
                )?.use { cursor ->
                    while (cursor.moveToNext()) {
                        val id = cursor.getString(0) ?: continue
                        val name = safeName(cursor.getString(1) ?: continue)
                        val mime = cursor.getString(2)
                        if (mime == DocumentsContract.Document.MIME_TYPE_DIR) {
                            val dir = File(parentDir, name)
                            dir.mkdirs()
                            stack.add(id to dir)
                        } else {
                            val ext = name.substringAfterLast('.', "").lowercase()
                            if (ext !in KEEP_EXTENSIONS) continue
                            val size = if (cursor.isNull(3)) -1L else cursor.getLong(3)
                            val out = File(parentDir, name)
                            if (out.exists() && size >= 0 && out.length() == size) continue
                            val doc = DocumentsContract.buildDocumentUriUsingTree(tree, id)
                            activity.contentResolver.openInputStream(doc)?.use { input ->
                                out.outputStream().use { input.copyTo(it) }
                            } ?: continue
                            copied++
                        }
                    }
                }
            }
            Log.i("SonoraFiles", "imported $copied files into ${dest.absolutePath}")
            dest.absolutePath
        } catch (e: Exception) {
            Log.w("SonoraFiles", "tree copy failed: $e")
            "ERROR:${e.message ?: e.toString()}"
        }
    }

    private fun copyFiles(activity: Activity, uris: List<Uri>): String {
        return try {
            val dir = File(activity.cacheDir, "picked").apply { mkdirs() }
            val paths = uris.map { uri ->
                val name = safeName(displayName(activity, uri, "picked-file"))
                val out = File(dir, name)
                activity.contentResolver.openInputStream(uri)?.use { input ->
                    out.outputStream().use { input.copyTo(it) }
                } ?: throw IllegalStateException("cannot open $name")
                out.absolutePath
            }
            paths.joinToString("\n")
        } catch (e: Exception) {
            Log.w("SonoraFiles", "file copy failed: $e")
            "ERROR:${e.message ?: e.toString()}"
        }
    }

    private fun stageCreate(activity: Activity, uri: Uri): String {
        val name = safeName(displayName(activity, uri, "sonora-export"))
        val staging = File(activity.filesDir, "exports/$name")
        staging.parentFile?.mkdirs()
        if (staging.exists()) staging.delete()
        Thread {
            // The caller writes the staging file after the prompt resolves; copy it to the
            // chosen document once it exists and its size has settled.
            var lastSize = -1L
            var stable = 0
            repeat(600) {
                Thread.sleep(500)
                if (staging.exists()) {
                    val size = staging.length()
                    if (size == lastSize && size > 0) {
                        if (++stable >= 3) {
                            try {
                                activity.contentResolver.openOutputStream(uri, "wt")?.use { out ->
                                    staging.inputStream().use { it.copyTo(out) }
                                }
                                Log.i("SonoraFiles", "exported ${staging.absolutePath}")
                            } catch (e: Exception) {
                                Log.w("SonoraFiles", "export copy failed: $e")
                            }
                            return@Thread
                        }
                    } else {
                        stable = 0
                        lastSize = size
                    }
                }
            }
        }.start()
        return staging.absolutePath
    }
}
