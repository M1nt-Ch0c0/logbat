import com.blogspot.cdcsutils.lognote.*
fun main() {
    val prefs = AppDataManager.getInstance("migration-fixture")
    prefs.saveAppData()
    prefs.saveAppHistory()
}
