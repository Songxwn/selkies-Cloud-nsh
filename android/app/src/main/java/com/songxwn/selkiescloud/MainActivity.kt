package com.songxwn.selkiescloud

import android.annotation.SuppressLint
import android.os.Bundle
import android.view.ViewGroup
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity

class MainActivity : AppCompatActivity() {
    private var webView: WebView? = null

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val url = try {
            startNsh(filesDir.absolutePath)
        } catch (t: Throwable) {
            null
        }

        if (url.isNullOrBlank()) {
            val error = TextView(this).apply {
                text = "Selkies Cloud 启动失败。\n请检查网络权限并重新打开应用。"
                textSize = 16f
                setPadding(48, 96, 48, 48)
            }
            setContentView(error)
            return
        }

        val view = WebView(this)
        view.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            databaseEnabled = true
            mediaPlaybackRequiresUserGesture = false
            mixedContentMode = WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
            cacheMode = WebSettings.LOAD_DEFAULT
        }
        view.webViewClient = WebViewClient()
        view.setBackgroundColor(0xFF080B14.toInt())
        view.loadUrl(url)
        webView = view
        setContentView(
            view,
            ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        )
    }

    @Deprecated("Android back button compatibility")
    override fun onBackPressed() {
        val view = webView
        if (view != null && view.canGoBack()) {
            view.goBack()
        } else {
            super.onBackPressed()
        }
    }

    override fun onDestroy() {
        webView?.destroy()
        webView = null
        super.onDestroy()
    }

    external fun startNsh(dataDir: String): String

    companion object {
        init {
            System.loadLibrary("selkies_cloud_nsh")
        }
    }
}