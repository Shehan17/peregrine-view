# Builds the Windows icons in assets/icons: icon.ico for the app from AppIcon.png,
# and file.ico for the files it opens from FileIcon.png, plus the PNGs of the
# Microsoft Store package in assets/msix/Images. Run it again after
# changing either picture: powershell -File assets/icons/make-ico.ps1
# Small sizes are plain bitmaps, which every tool reads; 256 px is a PNG.
Add-Type -AssemblyName System.Drawing

function Make-Ico($png, $ico) {
    $source = [System.Drawing.Image]::FromFile("$PSScriptRoot\$png")
    $sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
    $images = foreach ($size in $sizes) {
        $bmp = New-Object System.Drawing.Bitmap $size, $size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $g.DrawImage($source, 0, 0, $size, $size)
        $g.Dispose()
        $ms = New-Object System.IO.MemoryStream
        if ($size -ge 256) {
            $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        } else {
            # Small sizes as plain bitmaps: a header, the BGRA rows bottom-up,
            # then an all-zero mask (the alpha channel already holds the shape).
            $bw = New-Object System.IO.BinaryWriter $ms
            $bw.Write([uint32]40); $bw.Write([int32]$size); $bw.Write([int32]($size * 2))
            $bw.Write([uint16]1); $bw.Write([uint16]32); $bw.Write([uint32]0)
            $bw.Write([uint32]0); $bw.Write([int32]0); $bw.Write([int32]0); $bw.Write([uint32]0); $bw.Write([uint32]0)
            for ($y = $size - 1; $y -ge 0; $y--) {
                for ($x = 0; $x -lt $size; $x++) {
                    $c = $bmp.GetPixel($x, $y)
                    $bw.Write([byte]$c.B); $bw.Write([byte]$c.G); $bw.Write([byte]$c.R); $bw.Write([byte]$c.A)
                }
            }
            $maskRow = [int]([Math]::Ceiling($size / 32) * 4)
            $bw.Write((New-Object byte[] ($maskRow * $size)))
            $bw.Flush()
        }
        $bmp.Dispose()
        , $ms.ToArray()
    }
    $source.Dispose()

    $out = New-Object System.IO.MemoryStream
    $w = New-Object System.IO.BinaryWriter $out
    $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $dim = if ($sizes[$i] -ge 256) { 0 } else { $sizes[$i] }
        $w.Write([byte]$dim); $w.Write([byte]$dim); $w.Write([byte]0); $w.Write([byte]0)
        $w.Write([uint16]1); $w.Write([uint16]32)
        $w.Write([uint32]$images[$i].Length); $w.Write([uint32]$offset)
        $offset += $images[$i].Length
    }
    foreach ($img in $images) { $w.Write($img) }
    $w.Flush()
    [System.IO.File]::WriteAllBytes("$PSScriptRoot\$ico", $out.ToArray())
    "$($ico): $($out.Length) bytes, sizes $($sizes -join ', ')"
}

Make-Ico "AppIcon.png" "icon.ico"
Make-Ico "FileIcon.png" "file.ico"

# The pictures of the Microsoft Store package, in assets/msix/Images. The
# targetsize ones are what the taskbar, Start and Explorer pick from; the
# altform-unplated ones show the icon without a colored tile behind it.
function Make-Png($png, $size, $name) {
    $source = [System.Drawing.Image]::FromFile("$PSScriptRoot\$png")
    $bmp = New-Object System.Drawing.Bitmap $size, $size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.DrawImage($source, 0, 0, $size, $size)
    $g.Dispose()
    $bmp.Save("$PSScriptRoot\..\msix\Images\$name", [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $source.Dispose()
}

New-Item -ItemType Directory -Force "$PSScriptRoot\..\msix\Images" | Out-Null
Make-Png "AppIcon.png" 50 "StoreLogo.png"
Make-Png "AppIcon.png" 100 "StoreLogo.scale-200.png"
Make-Png "AppIcon.png" 150 "Square150x150Logo.png"
Make-Png "AppIcon.png" 300 "Square150x150Logo.scale-200.png"
Make-Png "AppIcon.png" 44 "Square44x44Logo.png"
Make-Png "AppIcon.png" 88 "Square44x44Logo.scale-200.png"
foreach ($size in 16, 24, 32, 48, 256) {
    Make-Png "AppIcon.png" $size "Square44x44Logo.targetsize-$($size)_altform-unplated.png"
    Make-Png "FileIcon.png" $size "FileLogo.targetsize-$size.png"
}
Make-Png "FileIcon.png" 44 "FileLogo.png"
"msix\Images: done"
